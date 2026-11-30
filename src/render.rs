//! The renderer. Per frame, in order (shader file in brackets):
//!
//! 1. **Shelter** (`shelter.wgsl`, compute, only when the weather needs it): the highest
//!    solid cell of each occupancy column, so rain and wet surfaces stop under roofs.
//! 2. **GI probes** (`gi.wgsl`, compute): a share of the light probes trace rays through
//!    the occupancy grid and update what light reaches them from six directions.
//! 3. **Upload**: changed bricks of bodies go into the shared brick pool (`brickpool.rs`):
//!    only non-empty 8×8×8 bricks are stored, each body keeps a table of where they are.
//! 4. **G-buffer** (`gbuffer.wgsl`): each visible body's bounding box is rasterised (bodies
//!    outside the view are skipped) and its bricks ray-marched. Writes colour + material
//!    id, normal, distance, depth.
//! 5. **Clouds** (`clouds.wgsl`, quarter size): ray-marched cloud layer, accumulated over frames.
//! 6. **Lighting** (`lighting.wgsl`): PBR shading. Sun shadows and AO traced through the
//!    world occupancy grid, GI from the probes, point/spot lights, caustics under water,
//!    wet and snowy surfaces, clouds over the sky.
//! 7. **Reflect** (`reflect.wgsl` + `ssr.wgsl`): reflections on shiny surfaces (screen
//!    space, then traced through the occupancy grid).
//! 8. **Water** (`water.wgsl`): the water surface, drawn over a copy of the scene it refracts.
//! 9. **Volumetric** (`volumetric.wgsl`, half size): fog lit by the sun and lights.
//! 10. **Composite** (`composite.wgsl`): outlines, haze, under-water murk, fog.
//! 11. **Particles** (`particles.wgsl`): smoke, fire, sparks…
//! 12. **Precipitation** (`precip.wgsl`): rain streaks and snowflakes into their own layer.
//! 13. **TAA** (`taa.wgsl`): temporal anti-aliasing.
//! 14. **Bloom, anamorphic streaks, auto exposure** (`bloom.wgsl`, `exposure.wgsl`).
//! 15. **Post** (`post.wgsl`): lens effects, tone mapping, grading. Then the **UI** (`ui.wgsl`).
//!
//! GPU copies of bodies are kept in sync through `Body::dirty` / `Body::revision`.

use crate::camera::Camera;
use crate::gpu_timer::GpuTimer;
use crate::light::MAX_LIGHTS;
use crate::material::hex_to_linear;
use crate::occupancy::LEVELS;
use crate::ui::{Ui, UiVertex, ATLAS_SIZE};
use crate::brickpool::{BodyBricks, BrickPool};
use crate::world::{BodyId, World};
use bytemuck::{Pod, Zeroable};
use glam::{IVec3, Mat4, UVec3, Vec2, Vec3};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// More UI than this in one frame is silently dropped.
const UI_MAX_VERTICES: usize = 60_000;
const MAX_PARTICLES: usize = 40_000;
const MAX_SPRITES: usize = 4096;
/// Width of the sprite atlas in pixels (it grows in height).
const ATLAS_W: u32 = 2048;
const BLOOM_LEVELS: usize = 6;
const ANA_LEVELS: usize = 5;
const WATER_GRID: u32 = 256;
const RIPPLE_SIZE: u32 = 256;
const PUFF_SIZE: u32 = 256;
/// Edge of the tiling cloud noise texture.
const NOISE_SIZE: u32 = 128;
/// Light probes traced per frame, at most (the rest keep last frame's light).
const GI_BUDGET: u32 = 8_000;
/// Frames after start (or after turning GI on) in which every probe is traced.
const GI_WARM: u32 = 12;
const MAX_RAIN: f32 = 14_000.0;
const MAX_SNOW: f32 = 9_000.0;

/// Names of the GPU timer scopes, in the order passes run.
pub const PASSES: &[&str] = &["gi", "gbuffer", "clouds", "lighting", "reflect", "water", "fog", "composite", "particles", "precip", "taa", "bloom", "post", "ui"];

/// Must match `Globals` in shaders/common.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    prev_view_proj: [[f32; 4]; 4],
    cam_pos: [f32; 4],
    screen: [f32; 4],
    frame: [f32; 4],
    misc: [f32; 4],
    to_sun: [f32; 4],
    sun_color: [f32; 4],
    sky_zenith: [f32; 4],
    sky_horizon: [f32; 4],
    ground: [f32; 4],
    occ_origin: [f32; 4],
    occ_dims: [f32; 4],
    fog: [f32; 4],
    fog_color: [f32; 4],
    water: [f32; 4],
    water_area: [f32; 4],
    water_deep: [f32; 4],
    water_shallow: [f32; 4],
    style_a: [f32; 4],
    style_b: [f32; 4],
    style_c: [f32; 4],
    style_d: [f32; 4],
    style_e: [f32; 4],
    anamorphic_color: [f32; 4],
    outline_color: [f32; 4],
    shadow_tint: [f32; 4],
    output: [f32; 4],
    clouds: [f32; 4],
    clouds_b: [f32; 4],
    weather: [f32; 4],
    flash: [f32; 4],
    wind: [f32; 4],
    gi: [f32; 4],
    gi_grid: [f32; 4],
    gi_update: [f32; 4],
    precip: [f32; 4],
    lens: [f32; 4],
}

/// Must match `Light` in shaders/common.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightGpu {
    pos_range: [f32; 4],
    color: [f32; 4],
    dir_cone: [f32; 4],
    extra: [f32; 4],
}

/// Must match `Inst` in shaders/particles.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ParticleGpu {
    pos_size: [f32; 4],
    vel_life: [f32; 4],
    color: [f32; 4],
    params: [f32; 4],
}

/// Must match `Inst` in shaders/sprites.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SpriteGpu {
    corner: [f32; 4],
    size: [f32; 4],
    rect: [f32; 4],
    prev: [f32; 4],
    /// Pivot x, y (the sprite position), squash x, y.
    xform: [f32; 4],
}

/// The sprite atlas: every baked frame of every sheet, and where each one is.
struct SpriteAtlas {
    bind: wgpu::BindGroup,
    tex: wgpu::Texture,
    /// Per sheet, per frame: top-left in the atlas.
    rects: Vec<Vec<[u32; 2]>>,
    revision: u32,
}

/// Must match `BodyU` in shaders/gbuffer.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BodyUniform {
    model: [[f32; 4]; 4],
    inv_model: [[f32; 4]; 4],
    size: [f32; 4],
    flags: [f32; 4],
    prev_model: [[f32; 4]; 4],
    /// x = offset of the body's brick table, yzw = table size in bricks.
    table: [u32; 4],
}

struct GpuBody {
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    size: UVec3,
    bricks: BodyBricks,
    revision: u32,
    /// Model matrix used last frame, for motion vectors.
    prev_model: Option<Mat4>,
    /// World-space box, for culling.
    bounds: (Vec3, Vec3),
}

/// Where the light probes are: one every `spacing` metres from `origin`, `dims` of them.
#[derive(Clone, Copy, Debug)]
struct GiGrid {
    dims: UVec3,
    origin: Vec3,
    spacing: f32,
    /// Each probe is traced every `period` frames.
    period: u32,
}

impl GiGrid {
    /// Bytes per row of probes in the buffer (8 per probe face, padded for texture copies).
    fn row_bytes(&self) -> u32 {
        (self.dims.x * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
    }

    /// Probes at least 0.6 m apart, at most 160 k of them, aligned to occupancy cells.
    fn for_occupancy(occ: &crate::occupancy::Occupancy) -> Self {
        let cells = occ.dims();
        let mut step = 2u32;
        loop {
            let dims = cells / step + 1;
            let count = dims.x * dims.y * dims.z;
            if (occ.voxel_size * step as f32 >= 0.6 && count <= 160_000 && dims.z * 6 <= 2048) || step >= 256 {
                return Self { dims, origin: occ.origin, spacing: occ.voxel_size * step as f32, period: count.div_ceil(GI_BUDGET).max(1) };
            }
            step *= 2;
        }
    }
}

/// Everything whose size follows the screen.
struct Targets {
    albedo: wgpu::TextureView,
    normal: wgpu::TextureView,
    dist: wgpu::TextureView,
    motion: wgpu::TextureView,
    depth: wgpu::TextureView,
    lit: wgpu::TextureView,
    spec: wgpu::TextureView,
    scene_a: wgpu::Texture,
    scene_a_view: wgpu::TextureView,
    scene_b: wgpu::Texture,
    scene_b_view: wgpu::TextureView,
    vol: wgpu::TextureView,
    hist: [wgpu::TextureView; 2],
    /// Cloud layer at quarter size; index = written this frame.
    clouds: [wgpu::TextureView; 2],
    precip: wgpu::TextureView,
    bloom: Vec<wgpu::TextureView>,
    ana: Vec<wgpu::TextureView>,
    /// Index = which cloud texture is read (the one written this frame).
    lighting_bind: [wgpu::BindGroup; 2],
    /// Index = which cloud texture is written (reads the other).
    clouds_bind: [wgpu::BindGroup; 2],
    precip_bind: wgpu::BindGroup,
    reflect_bind: wgpu::BindGroup,
    water_bind: wgpu::BindGroup,
    vol_bind: wgpu::BindGroup,
    composite_bind: wgpu::BindGroup,
    particles_bind: wgpu::BindGroup,
    /// Index = which history texture is written this frame.
    taa_bind: [wgpu::BindGroup; 2],
    bloom_first_bind: [wgpu::BindGroup; 2],
    /// `bloom_src[i]` samples bloom level i.
    bloom_src: Vec<wgpu::BindGroup>,
    ana_src: Vec<wgpu::BindGroup>,
    exposure_bind: [wgpu::BindGroup; 2],
    post_bind: [wgpu::BindGroup; 2],
}

struct Layouts {
    frame: wgpu::BindGroupLayout,
    lighting: wgpu::BindGroupLayout,
    clouds: wgpu::BindGroupLayout,
    precip: wgpu::BindGroupLayout,
    reflect: wgpu::BindGroupLayout,
    water: wgpu::BindGroupLayout,
    vol: wgpu::BindGroupLayout,
    composite: wgpu::BindGroupLayout,
    particles: wgpu::BindGroupLayout,
    taa: wgpu::BindGroupLayout,
    src: wgpu::BindGroupLayout,
    exposure: wgpu::BindGroupLayout,
    post: wgpu::BindGroupLayout,
}

struct Pipelines {
    gbuffer: wgpu::RenderPipeline,
    sprites: wgpu::RenderPipeline,
    gi: wgpu::ComputePipeline,
    shelter: wgpu::ComputePipeline,
    clouds: wgpu::RenderPipeline,
    precip: wgpu::RenderPipeline,
    lighting: wgpu::RenderPipeline,
    reflect: wgpu::RenderPipeline,
    water: wgpu::RenderPipeline,
    vol: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    particles: wgpu::RenderPipeline,
    taa: wgpu::RenderPipeline,
    bloom_first: wgpu::RenderPipeline,
    bloom_down: wgpu::RenderPipeline,
    bloom_up: wgpu::RenderPipeline,
    ana_first: wgpu::RenderPipeline,
    ana_down: wgpu::RenderPipeline,
    ana_up: wgpu::RenderPipeline,
    exposure: wgpu::RenderPipeline,
    post: wgpu::RenderPipeline,
    ui: wgpu::RenderPipeline,
}

pub struct Renderer {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Size of the 3D render (output × render scale).
    size: (u32, u32),
    /// Size of the final image.
    output: (u32, u32),
    scale: f32,
    globals: wgpu::Buffer,
    lights: wgpu::Buffer,
    palette: wgpu::Texture,
    palette_revision: u32,
    occupancy: wgpu::Texture,
    frame_bind: wgpu::BindGroup,
    /// Light probes: `probe_buffer` is updated in place by gi.wgsl, then copied into
    /// `probes`, which every pass samples.
    probes: wgpu::Texture,
    probe_buffer: wgpu::Buffer,
    gi_bind: wgpu::BindGroup,
    gi: GiGrid,
    /// Frames traced since GI was (re)started.
    gi_warm: u32,
    gi_was_on: bool,
    shelter_bind: wgpu::BindGroup,
    /// The occupancy grid changed since the shelter map was last made.
    shelter_dirty: bool,
    clouds_were_on: bool,
    _linear: wgpu::Sampler,
    repeat: wgpu::Sampler,
    cube: wgpu::Buffer,
    body_layout: wgpu::BindGroupLayout,
    pool: BrickPool,
    layouts: Layouts,
    pipes: Pipelines,
    ripple: wgpu::TextureView,
    puffs: wgpu::TextureView,
    exposure: [wgpu::TextureView; 2],
    water_vertices: wgpu::Buffer,
    water_indices: wgpu::Buffer,
    water_index_count: u32,
    particle_buffer: wgpu::Buffer,
    sprite_buffer: wgpu::Buffer,
    sprite_layout: wgpu::BindGroupLayout,
    atlas: Option<SpriteAtlas>,
    particle_scratch: Vec<(f32, ParticleGpu)>,
    ui_bind: wgpu::BindGroup,
    ui_buffer: wgpu::Buffer,
    targets: Targets,
    bodies: HashMap<BodyId, GpuBody>,
    frame: u32,
    prev_view_proj: Mat4,
    last_time: f32,
    /// Set when the history must not be used (first frame, resize, TAA toggled).
    reset_history: bool,
    taa_was_on: bool,
    timer: Option<GpuTimer>,
    /// CPU milliseconds spent in `render`, smoothed: occupancy, bodies, particles, encoding.
    pub cpu_ms: [f32; 4],
    /// Last frame's CPU ms: occupancy, bodies, particles, encode+submit, waiting in `finish`.
    pub cpu_last: [f32; 5],
}

fn tex_entry(binding: u32, ty: wgpu::TextureSampleType, dim: wgpu::TextureViewDimension) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Texture { sample_type: ty, view_dimension: dim, multisampled: false },
        count: None,
    }
}

fn tex2d(binding: u32, ty: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    tex_entry(binding, ty, wgpu::TextureViewDimension::D2)
}

const NF: wgpu::TextureSampleType = wgpu::TextureSampleType::Float { filterable: false };
const FL: wgpu::TextureSampleType = wgpu::TextureSampleType::Float { filterable: true };
const DT: wgpu::TextureSampleType = wgpu::TextureSampleType::Depth;

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn texture(device: &wgpu::Device, label: &str, size: (u32, u32), format: wgpu::TextureFormat, extra: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | extra,
        view_formats: &[],
    })
}

fn target(device: &wgpu::Device, label: &str, size: (u32, u32), format: wgpu::TextureFormat) -> wgpu::TextureView {
    texture(device, label, size, format, wgpu::TextureUsages::empty()).create_view(&Default::default())
}

fn bind_tex(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: wgpu::BindingResource::TextureView(view) }
}

fn group(device: &wgpu::Device, label: &str, layout: &wgpu::BindGroupLayout, views: &[&wgpu::TextureView]) -> wgpu::BindGroup {
    let entries: Vec<_> = views.iter().enumerate().map(|(i, v)| bind_tex(i as u32, v)).collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(label), layout, entries: &entries })
}

/// The 36 vertices of a unit cube, as triangles.
fn cube_vertices() -> Vec<[f32; 3]> {
    let c = |i: usize| [(i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32];
    let quads = [[0, 2, 6, 4], [1, 5, 7, 3], [0, 4, 5, 1], [2, 3, 7, 6], [0, 1, 3, 2], [4, 6, 7, 5]];
    quads.iter().flat_map(|q| [q[0], q[1], q[2], q[0], q[2], q[3]]).map(c).collect()
}

/// Water mesh: a square grid around the camera, fine near it and coarse far away.
fn water_grid() -> (Vec<[f32; 2]>, Vec<u32>) {
    let n = WATER_GRID;
    let warp = |i: u32| {
        let u = i as f32 / n as f32 * 2.0 - 1.0;
        1500.0 * u.signum() * (0.012 * u.abs() + 0.988 * u.abs().powi(4))
    };
    let mut verts = Vec::with_capacity(((n + 1) * (n + 1)) as usize);
    for j in 0..=n {
        for i in 0..=n {
            verts.push([warp(i), warp(j)]);
        }
    }
    let mut indices = Vec::with_capacity((n * n * 6) as usize);
    for j in 0..n {
        for i in 0..n {
            let a = j * (n + 1) + i;
            let (b, c, d) = (a + 1, a + n + 1, a + n + 2);
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    (verts, indices)
}

struct Rng(u64);

impl Rng {
    fn f(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    fn int(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.f() * (hi - lo + 1) as f32) as i32
    }
}

/// Seamless ripple texture: rg = surface tilt, b = blotchy noise for foam. Mip levels, largest first.
fn ripple_texture() -> Vec<Vec<u8>> {
    let size = RIPPLE_SIZE as usize;
    let mut rng = Rng(0x5EA5_1DE5);
    let tau = std::f32::consts::TAU;
    // Sine waves with whole-number frequencies tile perfectly.
    let waves: Vec<(f32, f32, f32, f32)> = (0..36)
        .map(|_| {
            let (fx, fy) = (rng.int(-12, 12) as f32, rng.int(-12, 12) as f32);
            let len = (fx * fx + fy * fy).sqrt().max(1.0);
            (fx, fy, rng.f() * tau, 1.0 / len.powf(1.1))
        })
        .collect();
    let blobs: Vec<(f32, f32, f32, f32)> = (0..20)
        .map(|_| {
            let (fx, fy) = (rng.int(-6, 6) as f32, rng.int(-6, 6) as f32);
            (fx, fy, rng.f() * tau, 1.0 / (fx * fx + fy * fy).sqrt().max(1.0))
        })
        .collect();
    let mut level = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let (u, v) = (x as f32 / size as f32 * tau, y as f32 / size as f32 * tau);
            let (mut dx, mut dy, mut blob) = (0.0, 0.0, 0.0);
            for &(fx, fy, phase, amp) in &waves {
                let c = (fx * u + fy * v + phase).cos() * amp;
                dx += c * fx;
                dy += c * fy;
            }
            for &(fx, fy, phase, amp) in &blobs {
                blob += (fx * u + fy * v + phase).sin() * amp;
            }
            let n = Vec3::new(-dx * 0.09, -dy * 0.09, 1.0).normalize();
            let i = (y * size + x) * 4;
            level[i] = ((n.x * 0.5 + 0.5) * 255.0) as u8;
            level[i + 1] = ((n.y * 0.5 + 0.5) * 255.0) as u8;
            level[i + 2] = ((blob * 0.16 + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
            level[i + 3] = 255;
        }
    }
    mips(level, size)
}

fn mips(first: Vec<u8>, size: usize) -> Vec<Vec<u8>> {
    let mut levels = vec![first];
    let mut s = size;
    while s > 1 {
        let prev = levels.last().unwrap();
        let h = s / 2;
        let mut next = vec![0u8; h * h * 4];
        for y in 0..h {
            for x in 0..h {
                for c in 0..4 {
                    let at = |xx: usize, yy: usize| prev[(yy * s + xx) * 4 + c] as u32;
                    next[(y * h + x) * 4 + c] = ((at(2 * x, 2 * y) + at(2 * x + 1, 2 * y) + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1)) / 4) as u8;
                }
            }
        }
        levels.push(next);
        s = h;
    }
    levels
}

/// Four soft cloud shapes in a 2×2 atlas (red channel = density).
fn puff_texture() -> Vec<u8> {
    let size = PUFF_SIZE as usize;
    let cell = size / 2;
    let mut out = vec![0u8; size * size * 4];
    let mut rng = Rng(0xC10D_5EED);
    for k in 0..4 {
        let (ox, oy) = ((k % 2) * cell, (k / 2) * cell);
        let blobs: Vec<(f32, f32, f32)> = (0..9).map(|_| (rng.f() * 0.5 - 0.25, rng.f() * 0.5 - 0.25, 0.12 + rng.f() * 0.16)).collect();
        let phase = rng.f() * 100.0;
        for y in 0..cell {
            for x in 0..cell {
                let (u, v) = (x as f32 / cell as f32 - 0.5, y as f32 / cell as f32 - 0.5);
                let mut d = 0.0f32;
                for &(bx, by, r) in &blobs {
                    let q = ((u - bx).powi(2) + (v - by).powi(2)).sqrt() / r;
                    d += (1.0 - q * q).max(0.0).powi(2);
                }
                // Value-noise detail, faded towards the cell edge so nothing gets cut off.
                let n = ((u * 13.0 + phase).sin() * (v * 11.0 - phase).cos() + (u * 27.0 - v * 23.0 + phase).sin() * 0.5) * 0.25 + 0.75;
                let edge = (1.0 - ((u * u + v * v).sqrt() / 0.5)).clamp(0.0, 1.0);
                let value = (d.min(1.4) / 1.4 * n * edge.powf(0.6)).clamp(0.0, 1.0);
                let i = ((oy + y) * size + ox + x) * 4;
                out[i] = (value * 255.0) as u8;
                out[i + 3] = 255;
            }
        }
    }
    out
}

/// Halton sequence, for sub-pixel camera jitter.
fn halton(mut i: u32, base: u32) -> f32 {
    let (mut f, mut r) = (1.0, 0.0);
    while i > 0 {
        f /= base as f32;
        r += f * (i % base) as f32;
        i /= base;
    }
    r
}

fn level_size(size: (u32, u32), level: usize) -> (u32, u32) {
    ((size.0 >> (level + 1)).max(1), (size.1 >> (level + 1)).max(1))
}

impl Renderer {
    /// `output_format` is the format of the views later passed to [`Renderer::render`].
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, output_format: wgpu::TextureFormat, size: (u32, u32), world: &World, ui: &Ui) -> Self {
        use wgpu::TextureViewDimension as D;
        let common = include_str!("shaders/common.wgsl");
        let ssr = include_str!("shaders/ssr.wgsl");
        let shader = |name: &str, parts: &[&str]| {
            let mut src = String::new();
            for p in parts {
                src.push_str(p);
                src.push('\n');
            }
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(name), source: wgpu::ShaderSource::Wgsl(src.into()) })
        };
        let gbuffer_sh = shader("gbuffer", &[common, include_str!("shaders/gbuffer.wgsl")]);
        let lighting_sh = shader("lighting", &[common, include_str!("shaders/lighting.wgsl")]);
        let reflect_sh = shader("reflect", &[common, ssr, include_str!("shaders/reflect.wgsl")]);
        let water_sh = shader("water", &[common, ssr, include_str!("shaders/water.wgsl")]);
        let vol_sh = shader("volumetric", &[common, include_str!("shaders/volumetric.wgsl")]);
        let composite_sh = shader("composite", &[common, include_str!("shaders/composite.wgsl")]);
        let particles_sh = shader("particles", &[common, include_str!("shaders/particles.wgsl")]);
        let taa_sh = shader("taa", &[common, include_str!("shaders/taa.wgsl")]);
        let bloom_sh = shader("bloom", &[common, include_str!("shaders/bloom.wgsl")]);
        let exposure_sh = shader("exposure", &[common, include_str!("shaders/exposure.wgsl")]);
        let post_sh = shader("post", &[common, include_str!("shaders/post.wgsl")]);
        let ui_sh = shader("ui", &[common, include_str!("shaders/ui.wgsl")]);
        let gi_sh = shader("gi", &[common, include_str!("shaders/gi.wgsl")]);
        let sprites_sh = shader("sprites", &[common, include_str!("shaders/sprites.wgsl")]);
        let clouds_sh = shader("clouds", &[common, include_str!("shaders/clouds.wgsl")]);
        let precip_sh = shader("precip", &[common, include_str!("shaders/precip.wgsl")]);
        let noise_sh = shader("noise", &[include_str!("shaders/noise.wgsl")]);
        let shelter_sh = shader("shelter", &[include_str!("shaders/shelter.wgsl")]);

        let layout = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries })
        };
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let vfc = vf | wgpu::ShaderStages::COMPUTE;
        let all = |mut e: wgpu::BindGroupLayoutEntry| {
            e.visibility = vfc;
            e
        };
        let storage_tex = |binding: u32, format: wgpu::TextureFormat, dim: D| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format, view_dimension: dim },
            count: None,
        };
        let layouts = Layouts {
            frame: layout(
                "frame",
                &[
                    uniform_entry(0, vfc),
                    all(tex2d(1, NF)),
                    all(tex_entry(2, FL, D::D3)),
                    all(sampler_entry(3)),
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: vfc,
                        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                        count: None,
                    },
                    all(tex_entry(5, FL, D::D3)),
                    all(sampler_entry(6)),
                    all(tex_entry(7, FL, D::D3)),
                    all(tex2d(8, NF)),
                ],
            ),
            lighting: layout("lighting", &[tex2d(0, NF), tex2d(1, NF), tex2d(2, NF), tex2d(3, FL)]),
            clouds: layout("clouds", &[tex2d(0, FL)]),
            precip: layout("precip", &[tex2d(0, NF)]),
            reflect: layout("reflect", &[tex2d(0, FL), tex2d(1, NF), tex2d(2, NF), tex2d(3, NF)]),
            water: layout("water", &[tex2d(0, FL), tex2d(1, NF), tex2d(2, FL), sampler_entry(3)]),
            vol: layout("volumetric", &[tex2d(0, DT)]),
            composite: layout("composite", &[tex2d(0, NF), tex2d(1, FL), tex2d(2, DT), tex2d(3, NF), tex2d(4, NF)]),
            particles: layout("particles", &[tex2d(0, FL), tex2d(1, DT)]),
            taa: layout("taa", &[tex2d(0, NF), tex2d(1, FL), tex2d(2, DT), tex2d(3, NF)]),
            src: layout("source", &[tex2d(0, FL)]),
            exposure: layout("exposure", &[tex2d(0, FL), tex2d(1, NF)]),
            post: layout("post", &[tex2d(0, FL), tex2d(1, FL), tex2d(2, FL), tex2d(3, FL), tex2d(4, NF), tex2d(5, FL), tex2d(6, NF)]),
        };
        let sprite_layout = layout("sprite atlas", &[tex2d(0, NF)]);
        let gi_layout = layout(
            "gi",
            &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        );
        let shelter_layout = layout("shelter", &[all(tex_entry(0, FL, D::D3)), storage_tex(1, wgpu::TextureFormat::R32Float, D::D2)]);
        let noise_layout = layout("noise", &[storage_tex(0, wgpu::TextureFormat::Rgba8Unorm, D::D3)]);
        let body_layout = layout("body", &[uniform_entry(0, vf)]);
        let pool = BrickPool::new(&device, BrickPool::layout(&device));
        let ui_layout = layout("ui", &[tex2d(0, FL), sampler_entry(1)]);

        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lights = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lights"),
            size: (MAX_LIGHTS * std::mem::size_of::<LightGpu>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let palette = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("palette"),
            size: wgpu::Extent3d { width: 256, height: 2, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let od = world.occupancy.dims();
        let occupancy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("occupancy"),
            size: wgpu::Extent3d { width: od.x, height: od.y, depth_or_array_layers: od.z },
            mip_level_count: LEVELS as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let linear = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let repeat = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("repeat"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let wrap = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("wrap"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let tex3d = |label: &str, size: UVec3, format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size.x, height: size.y, depth_or_array_layers: size.z },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format,
                usage,
                view_formats: &[],
            })
        };
        let tb = wgpu::TextureUsages::TEXTURE_BINDING;
        let noise = tex3d("cloud noise", UVec3::splat(NOISE_SIZE), wgpu::TextureFormat::Rgba8Unorm, tb | wgpu::TextureUsages::STORAGE_BINDING);
        let gi = GiGrid::for_occupancy(&world.occupancy);
        let probe_size = UVec3::new(gi.dims.x, gi.dims.y, gi.dims.z * 6);
        let probes = tex3d("probes", probe_size, HDR, tb | wgpu::TextureUsages::COPY_DST);
        let probe_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("probes"),
            size: (gi.row_bytes() * probe_size.y * probe_size.z) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let shelter = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shelter"),
            size: wgpu::Extent3d { width: od.x, height: od.z, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: tb | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let shelter_view = shelter.create_view(&Default::default());
        let occupancy_view = occupancy.create_view(&Default::default());
        let frame_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame"),
            layout: &layouts.frame,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                bind_tex(1, &palette.create_view(&Default::default())),
                bind_tex(2, &occupancy_view),
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&linear) },
                wgpu::BindGroupEntry { binding: 4, resource: lights.as_entire_binding() },
                bind_tex(5, &noise.create_view(&Default::default())),
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(&wrap) },
                bind_tex(7, &probes.create_view(&Default::default())),
                bind_tex(8, &shelter_view),
            ],
        });
        let gi_bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("gi"), layout: &gi_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: probe_buffer.as_entire_binding() }] });
        let shelter_bind = group(&device, "shelter", &shelter_layout, &[&occupancy_view, &shelter_view]);
        // The cloud noise is made once, on the GPU.
        {
            let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("noise"),
                layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("noise"), bind_group_layouts: &[Some(&noise_layout)], immediate_size: 0 })),
                module: &noise_sh,
                entry_point: Some("generate"),
                compilation_options: Default::default(),
                cache: None,
            });
            let bind = group(&device, "noise", &noise_layout, &[&noise.create_view(&Default::default())]);
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipe);
                pass.set_bind_group(0, &bind, &[]);
                pass.dispatch_workgroups(NOISE_SIZE / 4, NOISE_SIZE / 4, NOISE_SIZE / 4);
            }
            queue.submit([enc.finish()]);
        }

        // Small fixed textures.
        let upload_rgba = |label: &str, size: u32, levels: &[Vec<u8>]| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
                mip_level_count: levels.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (i, data) in levels.iter().enumerate() {
                let s = (size >> i).max(1);
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: i as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    data,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(s * 4), rows_per_image: Some(s) },
                    wgpu::Extent3d { width: s, height: s, depth_or_array_layers: 1 },
                );
            }
            tex.create_view(&Default::default())
        };
        let ripple = upload_rgba("ripples", RIPPLE_SIZE, &ripple_texture());
        let puffs = upload_rgba("puffs", PUFF_SIZE, &[puff_texture()]);
        let exposure = [
            target(&device, "exposure 0", (1, 1), wgpu::TextureFormat::R32Float),
            target(&device, "exposure 1", (1, 1), wgpu::TextureFormat::R32Float),
        ];

        // Pipelines.
        let pipeline_layout = |label: &str, groups: &[&wgpu::BindGroupLayout]| {
            let groups: Vec<Option<&wgpu::BindGroupLayout>> = groups.iter().map(|g| Some(*g)).collect();
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &groups, immediate_size: 0 })
        };
        let color = |format, blend| Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL });
        let additive = Some(wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent::OVER,
        });
        // Premultiplied colour; alpha (the outline ink) is only covered, never added to.
        let premultiplied = Some(wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        });
        let fullscreen = |label: &str, module: &wgpu::ShaderModule, entry: &str, group1: &wgpu::BindGroupLayout, targets: &[Option<wgpu::ColorTargetState>]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(label, &[&layouts.frame, group1])),
                vertex: wgpu::VertexState { module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module, entry_point: Some(entry), compilation_options: Default::default(), targets }),
                multiview_mask: None,
                cache: None,
            })
        };
        let depth_state = |write: bool| {
            Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(write), depth_compare: Some(wgpu::CompareFunction::Less), stencil: Default::default(), bias: Default::default() })
        };
        let compute = |label: &str, module: &wgpu::ShaderModule, entry: &str, groups: &[&wgpu::BindGroupLayout]| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(label, groups)),
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let gbuffer_targets = [
            color(wgpu::TextureFormat::Rgba8Unorm, None),
            color(HDR, None),
            color(wgpu::TextureFormat::R32Float, None),
            color(wgpu::TextureFormat::Rg16Float, None),
        ];
        let pipes = Pipelines {
            sprites: device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("sprites"),
                layout: Some(&pipeline_layout("sprites", &[&layouts.frame, &sprite_layout])),
                vertex: wgpu::VertexState {
                    module: &sprites_sh,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<SpriteGpu>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4],
                    })],
                },
                primitive: Default::default(),
                depth_stencil: depth_state(true),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &sprites_sh, entry_point: Some("fs"), compilation_options: Default::default(), targets: &gbuffer_targets }),
                multiview_mask: None,
                cache: None,
            }),
            gi: compute("gi", &gi_sh, "update", &[&layouts.frame, &gi_layout]),
            shelter: compute("shelter", &shelter_sh, "columns", &[&shelter_layout]),
            clouds: fullscreen("clouds", &clouds_sh, "fs", &layouts.clouds, &[color(HDR, None)]),
            precip: device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("precip"),
                layout: Some(&pipeline_layout("precip", &[&layouts.frame, &layouts.precip])),
                vertex: wgpu::VertexState { module: &precip_sh, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &precip_sh, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[color(HDR, premultiplied)] }),
                multiview_mask: None,
                cache: None,
            }),
            gbuffer: device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("gbuffer"),
                layout: Some(&pipeline_layout("gbuffer", &[&layouts.frame, &body_layout, &BrickPool::layout(&device)])),
                vertex: wgpu::VertexState {
                    module: &gbuffer_sh,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 12, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x3] })],
                },
                // Draw the box's inside faces so it still renders when the camera is inside it.
                primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
                depth_stencil: depth_state(true),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &gbuffer_sh,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[
                        color(wgpu::TextureFormat::Rgba8Unorm, None),
                        color(HDR, None),
                        color(wgpu::TextureFormat::R32Float, None),
                        color(wgpu::TextureFormat::Rg16Float, None),
                    ],
                }),
                multiview_mask: None,
                cache: None,
            }),
            lighting: fullscreen("lighting", &lighting_sh, "fs", &layouts.lighting, &[color(HDR, None), color(HDR, None)]),
            reflect: fullscreen("reflect", &reflect_sh, "fs", &layouts.reflect, &[color(HDR, None)]),
            water: device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("water"),
                layout: Some(&pipeline_layout("water", &[&layouts.frame, &layouts.water])),
                vertex: wgpu::VertexState {
                    module: &water_sh,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 8, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x2] })],
                },
                primitive: Default::default(),
                depth_stencil: depth_state(true),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &water_sh, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[color(HDR, None)] }),
                multiview_mask: None,
                cache: None,
            }),
            vol: fullscreen("volumetric", &vol_sh, "fs", &layouts.vol, &[color(HDR, None)]),
            composite: fullscreen("composite", &composite_sh, "fs", &layouts.composite, &[color(HDR, None)]),
            particles: device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("particles"),
                layout: Some(&pipeline_layout("particles", &[&layouts.frame, &layouts.particles])),
                vertex: wgpu::VertexState {
                    module: &particles_sh,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<ParticleGpu>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4],
                    })],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &particles_sh, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[color(HDR, premultiplied)] }),
                multiview_mask: None,
                cache: None,
            }),
            taa: fullscreen("taa", &taa_sh, "fs", &layouts.taa, &[color(HDR, None)]),
            bloom_first: fullscreen("bloom first", &bloom_sh, "down_first", &layouts.src, &[color(HDR, None)]),
            bloom_down: fullscreen("bloom down", &bloom_sh, "down", &layouts.src, &[color(HDR, None)]),
            bloom_up: fullscreen("bloom up", &bloom_sh, "up", &layouts.src, &[color(HDR, additive)]),
            ana_first: fullscreen("anamorphic first", &bloom_sh, "ana_first", &layouts.src, &[color(HDR, None)]),
            ana_down: fullscreen("anamorphic down", &bloom_sh, "ana_down", &layouts.src, &[color(HDR, None)]),
            ana_up: fullscreen("anamorphic up", &bloom_sh, "ana_up", &layouts.src, &[color(HDR, additive)]),
            exposure: fullscreen("exposure", &exposure_sh, "fs", &layouts.exposure, &[color(wgpu::TextureFormat::R32Float, None)]),
            post: fullscreen("post", &post_sh, "fs", &layouts.post, &[color(output_format, None)]),
            ui: device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ui"),
                layout: Some(&pipeline_layout("ui", &[&layouts.frame, &ui_layout])),
                vertex: wgpu::VertexState {
                    module: &ui_sh,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<UiVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x2, 4 => Float32x2, 5 => Float32x2],
                    })],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &ui_sh,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[color(output_format, Some(wgpu::BlendState::ALPHA_BLENDING))],
                }),
                multiview_mask: None,
                cache: None,
            }),
        };

        // UI atlas.
        let atlas_extent = wgpu::Extent3d { width: ATLAS_SIZE, height: ATLAS_SIZE, depth_or_array_layers: 1 };
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui atlas"),
            size: atlas_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            atlas.as_image_copy(),
            ui.atlas(),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(ATLAS_SIZE), rows_per_image: Some(ATLAS_SIZE) },
            atlas_extent,
        );
        let ui_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui"),
            layout: &ui_layout,
            entries: &[bind_tex(0, &atlas.create_view(&Default::default())), wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&linear) }],
        });

        let vertex_buffer = |label: &str, bytes: usize| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: bytes as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
        };
        let ui_buffer = vertex_buffer("ui", UI_MAX_VERTICES * std::mem::size_of::<UiVertex>());
        let particle_buffer = vertex_buffer("particles", MAX_PARTICLES * std::mem::size_of::<ParticleGpu>());
        let sprite_buffer = vertex_buffer("sprites", MAX_SPRITES * std::mem::size_of::<SpriteGpu>());
        let cube = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("cube"), contents: bytemuck::cast_slice(&cube_vertices()), usage: wgpu::BufferUsages::VERTEX });
        let (grid, indices) = water_grid();
        let water_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("water"), contents: bytemuck::cast_slice(&grid), usage: wgpu::BufferUsages::VERTEX });
        let water_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("water indices"), contents: bytemuck::cast_slice(&indices), usage: wgpu::BufferUsages::INDEX });

        let targets = Self::make_targets(&device, size, &layouts, &ripple, &puffs, &repeat, &exposure);
        let timer = GpuTimer::new(&device, &queue, PASSES);
        Self {
            device,
            queue,
            size,
            output: size,
            scale: 1.0,
            globals,
            lights,
            palette,
            palette_revision: u32::MAX,
            occupancy,
            frame_bind,
            probes,
            probe_buffer,
            gi_bind,
            gi,
            gi_warm: 0,
            gi_was_on: false,
            shelter_bind,
            shelter_dirty: true,
            clouds_were_on: false,
            _linear: linear,
            repeat,
            cube,
            body_layout,
            pool,
            layouts,
            pipes,
            ripple,
            puffs,
            exposure,
            water_vertices,
            water_indices,
            water_index_count: indices.len() as u32,
            particle_buffer,
            sprite_buffer,
            sprite_layout,
            atlas: None,
            particle_scratch: Vec::new(),
            ui_bind,
            ui_buffer,
            targets,
            bodies: HashMap::new(),
            frame: 0,
            prev_view_proj: Mat4::IDENTITY,
            last_time: 0.0,
            reset_history: true,
            taa_was_on: true,
            timer,
            cpu_ms: [0.0; 4],
            cpu_last: [0.0; 5],
        }
    }

    fn make_targets(
        device: &wgpu::Device,
        size: (u32, u32),
        l: &Layouts,
        ripple: &wgpu::TextureView,
        puffs: &wgpu::TextureView,
        repeat: &wgpu::Sampler,
        exposure: &[wgpu::TextureView; 2],
    ) -> Targets {
        let copy = wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST;
        let albedo = target(device, "albedo", size, wgpu::TextureFormat::Rgba8Unorm);
        let normal = target(device, "normal", size, HDR);
        let dist = target(device, "dist", size, wgpu::TextureFormat::R32Float);
        let motion = target(device, "motion", size, wgpu::TextureFormat::Rg16Float);
        let depth = target(device, "depth", size, DEPTH);
        let lit = target(device, "lit", size, HDR);
        let spec = target(device, "spec", size, HDR);
        let scene_a = texture(device, "scene a", size, HDR, copy);
        let scene_b = texture(device, "scene b", size, HDR, copy);
        let scene_a_view = scene_a.create_view(&Default::default());
        let scene_b_view = scene_b.create_view(&Default::default());
        let vol = target(device, "volumetric", ((size.0 / 2).max(1), (size.1 / 2).max(1)), HDR);
        let hist = [target(device, "history 0", size, HDR), target(device, "history 1", size, HDR)];
        let quarter = ((size.0 / 4).max(1), (size.1 / 4).max(1));
        let clouds = [target(device, "clouds 0", quarter, HDR), target(device, "clouds 1", quarter, HDR)];
        let precip = target(device, "precipitation", size, HDR);
        let bloom: Vec<_> = (0..BLOOM_LEVELS).map(|i| target(device, "bloom", level_size(size, i), HDR)).collect();
        let b0 = level_size(size, 0);
        let ana: Vec<_> = (0..ANA_LEVELS).map(|i| target(device, "anamorphic", ((b0.0 >> i).max(1), (b0.1 / 2).max(1)), HDR)).collect();

        let water_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water"),
            layout: &l.water,
            entries: &[bind_tex(0, &scene_b_view), bind_tex(1, &dist), bind_tex(2, ripple), wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(repeat) }],
        });
        Targets {
            lighting_bind: [group(device, "lighting 0", &l.lighting, &[&albedo, &normal, &dist, &clouds[0]]), group(device, "lighting 1", &l.lighting, &[&albedo, &normal, &dist, &clouds[1]])],
            clouds_bind: [group(device, "clouds 0", &l.clouds, &[&clouds[1]]), group(device, "clouds 1", &l.clouds, &[&clouds[0]])],
            precip_bind: group(device, "precipitation", &l.precip, &[&dist]),
            reflect_bind: group(device, "reflect", &l.reflect, &[&lit, &dist, &spec, &normal]),
            water_bind,
            vol_bind: group(device, "volumetric", &l.vol, &[&depth]),
            composite_bind: group(device, "composite", &l.composite, &[&scene_a_view, &vol, &depth, &normal, &dist]),
            particles_bind: group(device, "particles", &l.particles, &[puffs, &depth]),
            taa_bind: [group(device, "taa 0", &l.taa, &[&scene_b_view, &hist[1], &depth, &motion]), group(device, "taa 1", &l.taa, &[&scene_b_view, &hist[0], &depth, &motion])],
            bloom_first_bind: [group(device, "bloom first 0", &l.src, &[&hist[0]]), group(device, "bloom first 1", &l.src, &[&hist[1]])],
            bloom_src: bloom.iter().map(|v| group(device, "bloom level", &l.src, &[v])).collect(),
            ana_src: ana.iter().map(|v| group(device, "anamorphic level", &l.src, &[v])).collect(),
            exposure_bind: [
                group(device, "exposure 0", &l.exposure, &[&bloom[BLOOM_LEVELS - 1], &exposure[1]]),
                group(device, "exposure 1", &l.exposure, &[&bloom[BLOOM_LEVELS - 1], &exposure[0]]),
            ],
            post_bind: [
                group(device, "post 0", &l.post, &[&hist[0], &bloom[0], &bloom[2], &ana[0], &exposure[0], &precip, &dist]),
                group(device, "post 1", &l.post, &[&hist[1], &bloom[0], &bloom[2], &ana[0], &exposure[1], &precip, &dist]),
            ],
            albedo,
            normal,
            dist,
            motion,
            depth,
            lit,
            spec,
            scene_a,
            scene_a_view,
            scene_b,
            scene_b_view,
            vol,
            hist,
            clouds,
            precip,
            bloom,
            ana,
        }
    }

    /// Size of the final image.
    pub fn size(&self) -> (u32, u32) {
        self.output
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.output = (width.max(1), height.max(1));
        self.apply_scale(self.scale);
    }

    /// Re-creates the render targets if the output size or render scale changed.
    fn apply_scale(&mut self, scale: f32) {
        let scale = scale.clamp(0.1, 1.0);
        let size = (((self.output.0 as f32 * scale).round() as u32).max(1), ((self.output.1 as f32 * scale).round() as u32).max(1));
        self.scale = scale;
        if size != self.size {
            self.size = size;
            self.targets = Self::make_targets(&self.device, size, &self.layouts, &self.ripple, &self.puffs, &self.repeat, &self.exposure);
            self.reset_history = true;
        }
    }

    /// GPU milliseconds per pass, smoothed. Empty when the GPU cannot time passes.
    pub fn timings(&self) -> Vec<(&'static str, f32)> {
        match &self.timer {
            Some(t) => t.names().iter().copied().zip(t.results.iter().copied()).collect(),
            None => Vec::new(),
        }
    }

    /// GPU milliseconds for the whole frame, first pass to last (0 if unknown).
    /// Bodies with GPU resources.
    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    pub fn gpu_frame_ms(&self) -> f32 {
        self.timer.as_ref().map_or(0.0, |t| t.frame_ms)
    }

    /// GPU milliseconds of the most recently measured frame, unsmoothed.
    pub fn gpu_last_frame_ms(&self) -> f32 {
        self.timer.as_ref().map_or(0.0, |t| t.last_frame_ms)
    }

    pub fn reset_timings(&mut self) {
        if let Some(t) = &mut self.timer {
            t.reset();
        }
    }

    fn upload_palette(&mut self, world: &World) {
        if self.palette_revision == world.palette.revision {
            return;
        }
        self.palette_revision = world.palette.revision;
        let mut data = vec![0f32; 256 * 2 * 4];
        for (i, m) in world.palette.materials().iter().enumerate() {
            let [r, g, b] = hex_to_linear(&m.color);
            data[(i + 1) * 4..(i + 2) * 4].copy_from_slice(&[r, g, b, 1.0]);
            let row1 = (256 + i + 1) * 4;
            data[row1..row1 + 4].copy_from_slice(&[m.roughness, m.metallic, m.emissive, 0.0]);
        }
        self.queue.write_texture(
            self.palette.as_image_copy(),
            bytemuck::cast_slice(&data),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256 * 16), rows_per_image: Some(2) },
            wgpu::Extent3d { width: 256, height: 2, depth_or_array_layers: 1 },
        );
    }

    fn upload_occupancy(&mut self, world: &mut World) {
        world.refresh_occupancy();
        let regions = match world.occupancy.take_uploads() {
            None => vec![(IVec3::ZERO, world.occupancy.dims().as_ivec3() - 1)],
            Some(r) => r,
        };
        let occ = &world.occupancy;
        if !regions.is_empty() {
            self.shelter_dirty = true;
        }
        for (lo, hi) in regions {
            for level in 0..LEVELS {
                let (lo, hi) = (lo >> level as i32, hi >> level as i32);
                let extent = (hi - lo + 1).as_uvec3();
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.occupancy,
                        mip_level: level as u32,
                        origin: wgpu::Origin3d { x: lo.x as u32, y: lo.y as u32, z: lo.z as u32 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &occ.read_region(level, lo, hi),
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(extent.x), rows_per_image: Some(extent.y) },
                    wgpu::Extent3d { width: extent.x, height: extent.y, depth_or_array_layers: extent.z },
                );
            }
        }
    }

    /// Uploads changed bricks of every visible body and its transform.
    fn sync_bodies(&mut self, world: &mut World) {
        let gone: Vec<BodyId> = self.bodies.keys().copied().filter(|id| !world.body(*id).is_some_and(|b| b.visible)).collect();
        for id in gone {
            if let Some(g) = self.bodies.remove(&id) {
                self.pool.remove_body(g.bricks);
            }
        }
        let vs = world.voxel_size();
        let ids: Vec<BodyId> = world.bodies().filter(|(_, b)| b.visible).map(|(id, _)| id).collect();
        for id in ids {
            let body = world.body_mut_internal(id);
            let size = body.volume.size();
            // A body that grew or was cropped needs a new table.
            if self.bodies.get(&id).is_some_and(|g| g.size != size) {
                if let Some(g) = self.bodies.remove(&id) {
                    self.pool.remove_body(g.bricks);
                }
            }
            let mut fresh = false;
            if !self.bodies.contains_key(&id) {
                fresh = true;
                let uniform = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("body"),
                    size: std::mem::size_of::<BodyUniform>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("body"),
                    layout: &self.body_layout,
                    entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
                });
                let bricks = self.pool.add_body(&self.device, &self.queue, size);
                self.bodies.insert(id, GpuBody { uniform, bind, size, bricks, revision: u32::MAX, prev_model: None, bounds: (Vec3::ZERO, Vec3::ZERO) });
            }
            let gpu = self.bodies.get_mut(&id).expect("inserted above");

            let dirty = std::mem::take(&mut body.dirty);
            let full = (IVec3::ZERO, size.as_ivec3() - 1);
            let boxes: Vec<(IVec3, IVec3)> = if fresh || (gpu.revision != body.revision && dirty.is_empty()) { vec![full] } else { dirty };
            gpu.revision = body.revision;
            for (lo, hi) in boxes {
                let (lo, hi) = (lo.max(IVec3::ZERO), hi.min(full.1));
                if lo.cmpgt(hi).any() {
                    continue;
                }
                self.pool.upload(&self.device, &self.queue, &mut gpu.bricks, &body.volume, lo, hi);
            }

            let model = Mat4::from_scale_rotation_translation(Vec3::splat(vs * body.scale), body.rot, body.pos);
            let ext = size.as_vec3() * vs * body.scale;
            let (mut blo, mut bhi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for k in 0..8 {
                let c = Vec3::new((k & 1) as f32, ((k >> 1) & 1) as f32, ((k >> 2) & 1) as f32) * ext;
                let w = body.pos + body.rot * c;
                blo = blo.min(w);
                bhi = bhi.max(w);
            }
            gpu.bounds = (blo, bhi);
            let d = gpu.bricks.dims;
            let u = BodyUniform {
                model: model.to_cols_array_2d(),
                inv_model: model.inverse().to_cols_array_2d(),
                size: [size.x as f32, size.y as f32, size.z as f32, id as f32 * 0.6180339],
                flags: [(body.dynamic || body.rot.angle_between(glam::Quat::IDENTITY) > 1e-4) as u32 as f32, 0.0, 0.0, 0.0],
                prev_model: gpu.prev_model.unwrap_or(model).to_cols_array_2d(),
                table: [gpu.bricks.table, d.x, d.y, d.z],
            };
            gpu.prev_model = Some(model);
            self.queue.write_buffer(&gpu.uniform, 0, bytemuck::bytes_of(&u));
        }
    }

    /// GPU memory for voxels: (bytes reserved by the brick pool, bytes in use, table bytes).
    pub fn voxel_memory(&self) -> (u64, u64, u64) {
        self.pool.memory()
    }

    fn upload_lights(&mut self, world: &World) -> u32 {
        let lights: Vec<LightGpu> = world
            .all_lights()
            .filter(|l| l.intensity > 0.0 && l.range > 0.0)
            .take(MAX_LIGHTS)
            .map(|l| {
                let c = hex_to_linear(&l.color);
                let (outer, inner) = if l.cone > 0.0 {
                    let half = (l.cone * 0.5).to_radians();
                    (half.cos(), (half * 0.75).cos())
                } else {
                    (-2.0, -2.0)
                };
                LightGpu {
                    pos_range: l.pos.extend(l.range).to_array(),
                    color: [c[0] * l.intensity, c[1] * l.intensity, c[2] * l.intensity, l.shadows as u32 as f32],
                    dir_cone: l.dir.normalize_or(Vec3::NEG_Y).extend(outer).to_array(),
                    extra: [inner, l.volumetric, 0.0, 0.0],
                }
            })
            .collect();
        if !lights.is_empty() {
            self.queue.write_buffer(&self.lights, 0, bytemuck::cast_slice(&lights));
        }
        lights.len() as u32
    }

    /// Re-packs the sprite atlas when sheets were added, then fills the sprite instances.
    fn upload_sprites(&mut self, world: &mut World) -> u32 {
        let dirty = world.sprites.take_dirty();
        let sprites = &world.sprites;
        if sprites.sheets().is_empty() {
            return 0;
        }
        let rebuild = self.atlas.as_ref().is_none_or(|a| a.revision != sprites.revision);
        if rebuild {
            // Shelf packing, one row of frames per sheet run.
            let mut rects: Vec<Vec<[u32; 2]>> = Vec::new();
            let (mut x, mut y, mut row_h) = (0u32, 0u32, 0u32);
            for sh in sprites.sheets() {
                let mut r = Vec::new();
                for _ in &sh.frames {
                    if x + sh.width > ATLAS_W {
                        x = 0;
                        y += row_h;
                        row_h = 0;
                    }
                    r.push([x, y]);
                    x += sh.width;
                    row_h = row_h.max(sh.height);
                }
                rects.push(r);
            }
            let height = (y + row_h).max(1).next_power_of_two().min(8192);
            let mut data = vec![0u8; (ATLAS_W * height * 4) as usize];
            for (si, sh) in sprites.sheets().iter().enumerate() {
                for (fi, f) in sh.frames.iter().enumerate() {
                    let [ox, oy] = rects[si][fi];
                    for py in 0..sh.height {
                        if oy + py >= height {
                            continue;
                        }
                        for px in 0..sh.width {
                            let i = (py * sh.width + px) as usize;
                            let o = (((oy + py) * ATLAS_W + ox + px) * 4) as usize;
                            let n = f.normal[i];
                            data[o] = (n[0] as i32 + 127).clamp(0, 254) as u8;
                            data[o + 1] = (n[1] as i32 + 127).clamp(0, 254) as u8;
                            data[o + 3] = f.mat[i];
                        }
                    }
                }
            }
            if y + row_h > height {
                log::warn!("sprite atlas is full; some frames will be missing");
            }
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("sprite atlas"),
                size: wgpu::Extent3d { width: ATLAS_W, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            self.queue.write_texture(
                tex.as_image_copy(),
                &data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(ATLAS_W * 4), rows_per_image: Some(height) },
                wgpu::Extent3d { width: ATLAS_W, height, depth_or_array_layers: 1 },
            );
            let bind = group(&self.device, "sprite atlas", &self.sprite_layout, &[&tex.create_view(&Default::default())]);
            self.atlas = Some(SpriteAtlas { bind, tex, rects, revision: sprites.revision });
        }
        let atlas = self.atlas.as_ref().expect("made above");
        if !rebuild {
            // Frames redrawn since last time (puppets): upload just those.
            for (si, fi) in dirty {
                let sh = sprites.sheet(si);
                let Some(&[ox, oy]) = atlas.rects.get(si).and_then(|r| r.get(fi)) else { continue };
                let f = &sh.frames[fi];
                let mut data = vec![0u8; (sh.width * sh.height * 4) as usize];
                for (i, px) in data.chunks_exact_mut(4).enumerate() {
                    let n = f.normal[i];
                    px[0] = (n[0] as i32 + 127).clamp(0, 254) as u8;
                    px[1] = (n[1] as i32 + 127).clamp(0, 254) as u8;
                    px[3] = f.mat[i];
                }
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &atlas.tex, mip_level: 0, origin: wgpu::Origin3d { x: ox, y: oy, z: 0 }, aspect: wgpu::TextureAspect::All },
                    &data,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(sh.width * 4), rows_per_image: Some(sh.height) },
                    wgpu::Extent3d { width: sh.width, height: sh.height, depth_or_array_layers: 1 },
                );
            }
        }
        let mut list: Vec<SpriteGpu> = Vec::new();
        for (_, s) in sprites.iter() {
            if !s.visible || list.len() >= MAX_SPRITES {
                continue;
            }
            let sh = sprites.sheet(s.sheet);
            let frame = sprites.frame(s);
            let (corner, size) = sprites.card(s);
            let prev = corner + (s.prev_pos - s.pos);
            let [ax, ay] = atlas.rects[s.sheet][frame];
            list.push(SpriteGpu {
                corner: corner.extend(if s.facing < 0.0 { -1.0 } else { 1.0 }).to_array(),
                size: [size.x, size.y, sh.width as f32, sh.height as f32],
                rect: [ax as f32, ay as f32, s.tilt.to_radians(), 0.0],
                prev: prev.extend(0.0).to_array(),
                xform: [s.pos.x, s.pos.y, s.squash.x, s.squash.y],
            });
        }
        for (_, s) in world.sprites.iter_mut() {
            s.prev_pos = s.pos;
        }
        if !list.is_empty() {
            self.queue.write_buffer(&self.sprite_buffer, 0, bytemuck::cast_slice(&list));
        }
        list.len() as u32
    }

    /// Fills the particle buffer, far to near so see-through smoke layers correctly.
    fn upload_particles(&mut self, world: &World, camera: &Camera) -> u32 {
        let cam = camera.pos;
        let fwd = camera.forward();
        self.particle_scratch.clear();
        for p in &world.particles.list {
            let to = p.pos - cam;
            let along = to.dot(fwd);
            if along < -p.size * p.grow {
                continue; // behind the camera
            }
            let life = (p.age / p.life).clamp(0.0, 1.0);
            let size = p.size * (1.0 + (p.grow - 1.0) * life.powf(0.6));
            let gpu = ParticleGpu {
                pos_size: p.pos.extend(size).to_array(),
                vel_life: p.vel.extend(life).to_array(),
                color: p.color.extend(p.opacity).to_array(),
                params: [p.look as u32 as f32, p.glow, p.seed, 0.0],
            };
            self.particle_scratch.push((to.length_squared(), gpu));
            if self.particle_scratch.len() >= MAX_PARTICLES {
                break;
            }
        }
        self.particle_scratch.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let data: Vec<ParticleGpu> = self.particle_scratch.iter().map(|(_, p)| *p).collect();
        if !data.is_empty() {
            self.queue.write_buffer(&self.particle_buffer, 0, bytemuck::cast_slice(&data));
        }
        data.len() as u32
    }

    fn write_globals(&mut self, world: &World, camera: &Camera, time: f32, light_count: u32, taa: bool, fog_on: bool) -> Mat4 {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let view_proj = camera.view_proj(w / h);
        let jitter = if taa && world.style.pixel_height <= 0.0 { Vec2::new(halton(self.frame % 16 + 1, 2), halton(self.frame % 16 + 1, 3)) - 0.5 } else { Vec2::ZERO };
        let jittered = Mat4::from_translation(Vec3::new(jitter.x * 2.0 / w, jitter.y * 2.0 / h, 0.0)) * view_proj;
        let (env, style, occ) = (&world.env, &world.style, &world.occupancy);
        let rgb = |hex: &str, w: f32| {
            let [r, g, b] = hex_to_linear(hex);
            [r, g, b, w]
        };
        let to_sun = (-Vec3::from(env.sun_dir)).normalize_or(Vec3::Y);
        let sun = hex_to_linear(&env.sun_color).map(|c| c * env.sun_intensity);
        let pixel_angle = 2.0 * (camera.fov.to_radians() * 0.5).tan() / h;
        let dt = if self.reset_history { 1.0 / 60.0 } else { (time - self.last_time).clamp(0.0, 0.25) };
        let (water, water_area, deep, shallow) = match &world.water {
            Some(wt) => {
                let area = wt.area.unwrap_or([-1e9, -1e9, 1e9, 1e9]);
                let under = camera.pos.y < wt.level && wt.covers(camera.pos.x, camera.pos.z);
                ([wt.level, wt.clarity.max(0.1), wt.waves, wt.wave_length], area, rgb(&wt.color, 1.0), rgb(&wt.shallow, under as u32 as f32))
            }
            None => ([-1e9, 1.0, 0.0, 1.0], [0.0; 4], [0.0; 4], [0.0; 4]),
        };
        // Weather: clouds grey the sky, rain darkens it, haze thickens.
        let wt = &world.weather;
        let cover = wt.clouds.clamp(0.0, 1.0);
        let grey = cover * cover * 0.9;
        let dim = 1.0 - (0.45 * wt.rain.clamp(0.0, 1.0) + 0.25 * wt.snow.clamp(0.0, 1.0)) * cover;
        let luma = |c: [f32; 4]| c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
        let (mut zenith, mut horizon) = (rgb(&env.sky_zenith, env.ambient_intensity), rgb(&env.sky_horizon, env.fog_density + wt.haze.max(0.0)));
        let (lz, lh) = (luma(zenith), luma(horizon));
        for i in 0..3 {
            zenith[i] = (zenith[i] + ((lh * 0.8 + lz * 0.2) - zenith[i]) * grey) * dim;
            horizon[i] = (horizon[i] + (lh * 0.95 - horizon[i]) * grey) * dim;
        }
        let ws = &world.weather_state;
        let clouds_on = cover > 0.0;
        let gi = self.gi;
        let gi_on = style.gi > 0.0;
        let warming = self.gi_warm < GI_WARM;
        let precip = |amount: f32, max: f32| if amount > 0.0 { (amount.clamp(0.0, 1.0) * style.precipitation.clamp(0.0, 1.0) * max).floor() } else { 0.0 };
        let g = Globals {
            view_proj: jittered.to_cols_array_2d(),
            inv_view_proj: jittered.inverse().to_cols_array_2d(),
            prev_view_proj: if self.reset_history { view_proj } else { self.prev_view_proj }.to_cols_array_2d(),
            cam_pos: camera.pos.extend(time).to_array(),
            screen: [w, h, 1.0 / w, 1.0 / h],
            frame: [jitter.x, jitter.y, self.frame as f32, dt],
            misc: [if !taa || self.reset_history { 1.0 } else { 0.08 }, light_count as f32, self.reset_history as u32 as f32, world.voxel_size()],
            to_sun: to_sun.extend(env.sun_softness.max(0.0)).to_array(),
            sun_color: [sun[0], sun[1], sun[2], env.shadow_samples.clamp(1, 16) as f32],
            sky_zenith: zenith,
            sky_horizon: horizon,
            ground: rgb(&env.ground, env.ao_strength),
            occ_origin: occ.origin.extend(occ.voxel_size).to_array(),
            occ_dims: occ.dims().as_vec3().extend(LEVELS as f32).to_array(),
            fog: [env.volumetric.max(0.0), env.volumetric_height, env.volumetric_anisotropy.clamp(-0.95, 0.95), env.volumetric_noise.clamp(0.0, 1.0)],
            fog_color: rgb(&env.volumetric_color, fog_on as u32 as f32),
            water,
            water_area,
            water_deep: deep,
            water_shallow: shallow,
            style_a: [style.outline, style.posterize, style.saturation, style.vignette],
            style_b: [style.voxel_jitter, style.grid, style.exposure, style.contrast],
            style_c: [style.bevel.clamp(0.0, 0.5), style.tilt_shift, style.bloom, style.grain],
            style_d: [style.anamorphic, style.lens_flare, style.chromatic, style.sharpen],
            style_e: [style.auto_exposure.clamp(0.0, 1.0), style.tonemap, style.ssr, style.crosshair],
            anamorphic_color: rgb(&style.anamorphic_color, 0.0),
            outline_color: rgb(&style.outline_color, pixel_angle),
            shadow_tint: rgb(&style.shadow_tint, style.debug),
            output: [self.output.0 as f32, self.output.1 as f32, 1.0 / self.output.0 as f32, 1.0 / self.output.1 as f32],
            clouds: [cover, wt.cloud_density.max(0.0), wt.cloud_altitude, wt.cloud_thickness.max(50.0)],
            clouds_b: [ws.cloud_offset.x, ws.cloud_offset.y, wt.cloud_scale.max(0.1), if clouds_on { style.clouds.max(0.0) } else { 0.0 }],
            weather: [ws.wetness, ws.snow_cover, wt.rain.clamp(0.0, 1.0), wt.snow.clamp(0.0, 1.0)],
            flash: ws.flash_dir.extend(ws.flash).to_array(),
            wind: [wt.wind[0], wt.wind[1], wt.wind[2], style.rt_reflections],
            gi: [gi.dims.x as f32, gi.dims.y as f32, gi.dims.z as f32, if gi_on { style.gi } else { 0.0 }],
            gi_grid: gi.origin.extend(gi.spacing).to_array(),
            gi_update: [style.gi_rays.clamp(4.0, 64.0).round(), gi.period as f32, if warming { 1.0 / (self.gi_warm + 1) as f32 } else { 0.1 }, warming as u32 as f32],
            lens: [style.dof.max(0.0), style.focus.max(0.0), style.letterbox.max(0.0), 0.0],
            precip: [precip(wt.rain, MAX_RAIN), precip(wt.snow, MAX_SNOW), (clouds_on && !self.clouds_were_on) as u32 as f32, (style.pixel_height > 0.0) as u32 as f32],
        };
        self.queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
        view_proj
    }

    /// Draws the world into `output`, which must match the renderer's size and output format.
    pub fn render(&mut self, world: &mut World, camera: &Camera, ui: &Ui, time: f32, output: &wgpu::TextureView) {
        let _ = self.device.poll(wgpu::PollType::Poll);
        if let Some(t) = &mut self.timer {
            t.collect();
        }
        let wanted = if world.style.pixel_height > 0.0 { (world.style.pixel_height / self.output.1 as f32).clamp(0.1, 1.0) } else { world.style.render_scale.clamp(0.25, 1.0) };
        if (wanted - self.scale).abs() > 1e-3 {
            self.apply_scale(wanted);
        }
        let taa = world.style.taa > 0.5;
        if taa != self.taa_was_on {
            self.reset_history = true;
            self.taa_was_on = taa;
        }
        let under = world.water.as_ref().is_some_and(|w| camera.pos.y < w.level && w.covers(camera.pos.x, camera.pos.z));
        let fog_on = world.env.volumetric > 0.0 || under;

        let clock = std::time::Instant::now();
        let mut last = [0.0f32; 5];
        let mut lap = |slot: usize, cpu: &mut [f32; 4], since: &mut std::time::Instant| {
            let ms = since.elapsed().as_secs_f32() * 1000.0;
            cpu[slot] = cpu[slot] * 0.9 + ms * 0.1;
            last[slot] = ms;
            *since = std::time::Instant::now();
        };
        let mut since = clock;
        let mut cpu = self.cpu_ms;
        self.upload_palette(world);
        self.upload_occupancy(world);
        lap(0, &mut cpu, &mut since);
        self.sync_bodies(world);
        let light_count = self.upload_lights(world);
        lap(1, &mut cpu, &mut since);
        let particle_count = self.upload_particles(world, camera);
        let sprite_count = self.upload_sprites(world);
        lap(2, &mut cpu, &mut since);
        let gi_on = world.style.gi > 0.0;
        if gi_on && !self.gi_was_on {
            self.gi_warm = 0;
        }
        self.gi_was_on = gi_on;
        let clouds_on = world.weather.clouds > 0.0;
        let (rain, snow) = (world.weather.rain > 0.0, world.weather.snow > 0.0);
        let shelter_needed = rain || snow || world.weather_state.wetness > 0.0 || world.weather_state.snow_cover > 0.0 || world.weather_state.flash > 0.0;
        let view_proj = self.write_globals(world, camera, time, light_count, taa, fog_on);
        let precip_count = {
            let st = &world.style;
            let n = |a: f32, max: f32| if a > 0.0 { (a.clamp(0.0, 1.0) * st.precipitation.clamp(0.0, 1.0) * max) as u32 } else { 0 };
            (n(world.weather.rain, MAX_RAIN), n(world.weather.snow, MAX_SNOW))
        };
        let ui_verts = &ui.vertices()[..ui.vertices().len().min(UI_MAX_VERTICES)];
        if !ui_verts.is_empty() {
            self.queue.write_buffer(&self.ui_buffer, 0, bytemuck::cast_slice(ui_verts));
        }
        let parity = (self.frame & 1) as usize;
        let t = &self.targets;

        let mut enc = self.device.create_command_encoder(&Default::default());
        let query_set = self.timer.as_ref().map(|t| t.query_set());
        let used = std::cell::RefCell::new(vec![false; PASSES.len()]);
        let used_ref = &used;
        let ts = move |scope: &str, first: bool, last: bool| timestamps(query_set, used_ref, scope, first, last);
        let att = |view, load| {
            Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let frame_bind = &self.frame_bind;
        let fullscreen = |enc: &mut wgpu::CommandEncoder, label: &str, pipe: &wgpu::RenderPipeline, bind: &wgpu::BindGroup, view: &wgpu::TextureView, load, tw| {
            fullscreen_pass(enc, label, pipe, frame_bind, bind, view, load, tw);
        };

        // 1. Shelter map (where rain reaches) after the occupancy grid changed, if weather needs it.
        if self.shelter_dirty && shelter_needed {
            self.shelter_dirty = false;
            let od = world.occupancy.dims();
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("shelter"), timestamp_writes: None });
            pass.set_pipeline(&self.pipes.shelter);
            pass.set_bind_group(0, &self.shelter_bind, &[]);
            pass.dispatch_workgroups(od.x.div_ceil(8), od.z.div_ceil(8), 1);
        }

        // 2. GI: trace this frame's share of the probes, then make the result current.
        if gi_on {
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("gi"), timestamp_writes: compute_timestamps(query_set, used_ref, "gi") });
                pass.set_pipeline(&self.pipes.gi);
                pass.set_bind_group(0, frame_bind, &[]);
                pass.set_bind_group(1, &self.gi_bind, &[]);
                let d = self.gi.dims;
                let count = d.x * d.y * d.z;
                let threads = if self.gi_warm < GI_WARM { count } else { count.div_ceil(self.gi.period) };
                pass.dispatch_workgroups(threads.div_ceil(64), 1, 1);
            }
            let d = self.gi.dims;
            enc.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo { buffer: &self.probe_buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(self.gi.row_bytes()), rows_per_image: Some(d.y) } },
                self.probes.as_image_copy(),
                self.probes.size(),
            );
        }

        // 4. G-buffer (3, the upload, happened in sync_bodies).
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gbuffer"),
                color_attachments: &[
                    att(&t.albedo, clear),
                    att(&t.normal, clear),
                    att(&t.dist, clear),
                    att(&t.motion, wgpu::LoadOp::Clear(wgpu::Color { r: 100.0, g: 100.0, b: 0.0, a: 0.0 })),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: ts("gbuffer", true, true),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipes.gbuffer);
            pass.set_bind_group(0, frame_bind, &[]);
            pass.set_bind_group(2, &self.pool.bind, &[]);
            pass.set_vertex_buffer(0, self.cube.slice(..));
            let planes = frustum_planes(view_proj);
            for gpu in self.bodies.values() {
                if !in_frustum(&planes, gpu.bounds) {
                    continue;
                }
                pass.set_bind_group(1, &gpu.bind, &[]);
                pass.draw(0..36, 0..1);
            }
            if let (Some(atlas), true) = (&self.atlas, sprite_count > 0) {
                pass.set_pipeline(&self.pipes.sprites);
                pass.set_bind_group(0, frame_bind, &[]);
                pass.set_bind_group(1, &atlas.bind, &[]);
                pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
                pass.draw(0..6, 0..sprite_count);
            }
        }

        // 5. Clouds, blended into last frame's.
        if clouds_on && world.style.clouds > 0.0 {
            fullscreen(&mut enc, "clouds", &self.pipes.clouds, &t.clouds_bind[parity], &t.clouds[parity], clear, ts("clouds", true, true));
        }

        // 6. Lighting.
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lighting"),
                color_attachments: &[att(&t.lit, clear), att(&t.spec, clear)],
                timestamp_writes: ts("lighting", true, true),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipes.lighting);
            pass.set_bind_group(0, frame_bind, &[]);
            pass.set_bind_group(1, &t.lighting_bind[parity], &[]);
            pass.draw(0..3, 0..1);
        }

        // 7. Reflections.
        fullscreen(&mut enc, "reflect", &self.pipes.reflect, &t.reflect_bind, &t.scene_a_view, clear, ts("reflect", true, true));

        // 8. Water, over a copy of the scene it can look through.
        if world.water.is_some() {
            enc.copy_texture_to_texture(t.scene_a.as_image_copy(), t.scene_b.as_image_copy(), t.scene_a.size());
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("water"),
                color_attachments: &[att(&t.scene_a_view, wgpu::LoadOp::Load)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: ts("water", true, true),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipes.water);
            pass.set_bind_group(0, frame_bind, &[]);
            pass.set_bind_group(1, &t.water_bind, &[]);
            pass.set_vertex_buffer(0, self.water_vertices.slice(..));
            pass.set_index_buffer(self.water_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.water_index_count, 0, 0..1);
        }

        // 9–10. Fog, then composite into scene B.
        if fog_on {
            fullscreen(&mut enc, "volumetric", &self.pipes.vol, &t.vol_bind, &t.vol, clear, ts("fog", true, true));
        }
        fullscreen(&mut enc, "composite", &self.pipes.composite, &t.composite_bind, &t.scene_b_view, clear, ts("composite", true, true));

        // 11. Particles.
        if particle_count > 0 {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("particles"),
                color_attachments: &[att(&t.scene_b_view, wgpu::LoadOp::Load)],
                timestamp_writes: ts("particles", true, true),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipes.particles);
            pass.set_bind_group(0, frame_bind, &[]);
            pass.set_bind_group(1, &t.particles_bind, &[]);
            pass.set_vertex_buffer(0, self.particle_buffer.slice(..));
            pass.draw(0..6, 0..particle_count);
        }

        // 12. Rain and snow into their own layer (post.wgsl lays it over the image).
        if precip_count.0 + precip_count.1 > 0 {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("precip"),
                color_attachments: &[att(&t.precip, clear)],
                timestamp_writes: ts("precip", true, true),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipes.precip);
            pass.set_bind_group(0, frame_bind, &[]);
            pass.set_bind_group(1, &t.precip_bind, &[]);
            pass.draw(0..6, 0..precip_count.0 + precip_count.1);
        }

        // 13. TAA into this frame's history texture.
        fullscreen(&mut enc, "taa", &self.pipes.taa, &t.taa_bind[parity], &t.hist[parity], clear, ts("taa", true, true));

        // 14. Bloom chain down, anamorphic streaks, exposure, bloom back up.
        let n = BLOOM_LEVELS;
        for i in 0..n {
            let (pipe, bind) = if i == 0 { (&self.pipes.bloom_first, &t.bloom_first_bind[parity]) } else { (&self.pipes.bloom_down, &t.bloom_src[i - 1]) };
            fullscreen(&mut enc, "bloom down", pipe, bind, &t.bloom[i], clear, ts("bloom", i == 0, false));
        }
        if world.style.anamorphic > 0.0 {
            fullscreen(&mut enc, "anamorphic", &self.pipes.ana_first, &t.bloom_src[0], &t.ana[0], clear, ts("bloom", false, false));
            for i in 1..ANA_LEVELS {
                fullscreen(&mut enc, "anamorphic down", &self.pipes.ana_down, &t.ana_src[i - 1], &t.ana[i], clear, ts("bloom", false, false));
            }
            for i in (0..ANA_LEVELS - 1).rev() {
                fullscreen(&mut enc, "anamorphic up", &self.pipes.ana_up, &t.ana_src[i + 1], &t.ana[i], wgpu::LoadOp::Load, ts("bloom", false, false));
            }
        }
        fullscreen(&mut enc, "exposure", &self.pipes.exposure, &t.exposure_bind[parity], &self.exposure[parity], clear, ts("bloom", false, false));
        for i in (0..n - 1).rev() {
            fullscreen(&mut enc, "bloom up", &self.pipes.bloom_up, &t.bloom_src[i + 1], &t.bloom[i], wgpu::LoadOp::Load, ts("bloom", false, i == 0));
        }

        // 15. Post, then UI.
        fullscreen(&mut enc, "post", &self.pipes.post, &t.post_bind[parity], output, clear, ts("post", true, true));
        if !ui_verts.is_empty() {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui"),
                color_attachments: &[att(output, wgpu::LoadOp::Load)],
                timestamp_writes: ts("ui", true, true),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipes.ui);
            pass.set_bind_group(0, frame_bind, &[]);
            pass.set_bind_group(1, &self.ui_bind, &[]);
            pass.set_vertex_buffer(0, self.ui_buffer.slice(..));
            pass.draw(0..ui_verts.len() as u32, 0..1);
        }

        let used = used.into_inner();
        let slot = self.timer.as_mut().and_then(|t| {
            t.used = used;
            t.resolve(&mut enc)
        });
        self.queue.submit([enc.finish()]);
        if let Some(t) = &mut self.timer {
            t.after_submit(slot);
        }
        lap(3, &mut cpu, &mut since);
        self.cpu_ms = cpu;
        self.cpu_last = last;
        self.prev_view_proj = view_proj;
        self.last_time = time;
        self.reset_history = false;
        self.frame += 1;
        if gi_on {
            self.gi_warm = self.gi_warm.saturating_add(1);
        }
        self.clouds_were_on = clouds_on && world.style.clouds > 0.0;
    }

    /// Renders one frame off-screen and returns it as tightly packed RGBA8 (sRGB) pixels.
    /// `warmup` extra frames are drawn first (same moment in time) so TAA and auto exposure
    /// settle, as they would in a running game.
    pub fn render_to_pixels(&mut self, world: &mut World, camera: &Camera, ui: &Ui, time: f32, warmup: u32) -> Vec<u8> {
        let (w, h) = self.output;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screenshot"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        for i in 0..warmup {
            // Pretend a sliver of time passes so exposure can adapt; the scene itself stays put.
            self.render(world, camera, ui, time - (warmup - i) as f32 * 1e-6, &view);
            self.last_time = time - 0.1;
        }
        self.render(world, camera, ui, time, &view);

        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("screenshot readback failed"));
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("gpu poll failed");
        if let Some(t) = &mut self.timer {
            t.collect();
        }
        let data = buffer.slice(..).get_mapped_range().expect("screenshot buffer not mapped");
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let start = y * row as usize;
            out.extend_from_slice(&data[start..start + w as usize * 4]);
        }
        out
    }

    /// Waits for the GPU to finish and collects pass timings (for benchmarks).
    pub fn finish(&mut self) {
        let t = std::time::Instant::now();
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        self.cpu_last[4] = t.elapsed().as_secs_f32() * 1000.0;
        if let Some(t) = &mut self.timer {
            t.collect();
        }
    }
}

fn timestamps<'a>(set: Option<&'a wgpu::QuerySet>, used: &std::cell::RefCell<Vec<bool>>, scope: &str, first: bool, last: bool) -> Option<wgpu::RenderPassTimestampWrites<'a>> {
    let set = set?;
    if !first && !last {
        return None;
    }
    let i = PASSES.iter().position(|n| *n == scope).unwrap_or_else(|| panic!("unknown pass '{scope}'"));
    used.borrow_mut()[i] = true;
    let i = i as u32;
    Some(wgpu::RenderPassTimestampWrites { query_set: set, beginning_of_pass_write_index: first.then_some(i * 2), end_of_pass_write_index: last.then_some(i * 2 + 1) })
}

fn compute_timestamps<'a>(set: Option<&'a wgpu::QuerySet>, used: &std::cell::RefCell<Vec<bool>>, scope: &str) -> Option<wgpu::ComputePassTimestampWrites<'a>> {
    let set = set?;
    let i = PASSES.iter().position(|n| *n == scope).unwrap_or_else(|| panic!("unknown pass '{scope}'"));
    used.borrow_mut()[i] = true;
    let i = i as u32;
    Some(wgpu::ComputePassTimestampWrites { query_set: set, beginning_of_pass_write_index: Some(i * 2), end_of_pass_write_index: Some(i * 2 + 1) })
}

#[allow(clippy::too_many_arguments)]
fn fullscreen_pass(
    enc: &mut wgpu::CommandEncoder,
    label: &str,
    pipe: &wgpu::RenderPipeline,
    frame_bind: &wgpu::BindGroup,
    bind: &wgpu::BindGroup,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    tw: Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
        timestamp_writes: tw,
        ..Default::default()
    });
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, frame_bind, &[]);
    pass.set_bind_group(1, bind, &[]);
    pass.draw(0..3, 0..1);
}

/// Copies one box of a body's voxels into its 3D texture.
/// The six planes (a, b, c, d with a·x + b·y + c·z + d >= 0 inside) of a view frustum.
fn frustum_planes(m: Mat4) -> [glam::Vec4; 6] {
    let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2]
}

/// False only when the box is certainly outside the frustum.
fn in_frustum(planes: &[glam::Vec4; 6], (lo, hi): (Vec3, Vec3)) -> bool {
    planes.iter().all(|p| {
        // The box corner furthest along the plane normal.
        let c = Vec3::new(if p.x >= 0.0 { hi.x } else { lo.x }, if p.y >= 0.0 { hi.y } else { lo.y }, if p.z >= 0.0 { hi.z } else { lo.z });
        p.truncate().dot(c) + p.w >= 0.0
    })
}

/// Opens the GPU. Pass the window surface when there is one so a compatible adapter is picked.
pub async fn open_gpu(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> anyhow::Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, compatible_surface: surface, ..Default::default() })
        .await?;
    let info = adapter.get_info();
    log::info!("gpu: {} ({:?})", info.name, info.backend);
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("moloz"),
            required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
            required_limits: adapter.limits(),
            ..Default::default()
        })
        .await?;
    Ok((adapter, device, queue))
}
