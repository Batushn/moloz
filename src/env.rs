//! Look of the world: lighting and atmosphere (`Environment`), water (`Water`) and art
//! direction / post-processing (`Style`). All plain data, loadable from a scene file and
//! safe to change every frame.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Environment {
    /// Direction the sunlight travels (it points away from the sun). Need not be normalised.
    pub sun_dir: [f32; 3],
    pub sun_color: String,
    pub sun_intensity: f32,
    /// Angular radius of the sun in radians. Bigger = softer shadow edges.
    pub sun_softness: f32,
    /// Shadow rays per pixel (1..=16). With `Style::taa` on, 1–2 is usually enough.
    pub shadow_samples: u32,
    pub sky_zenith: String,
    pub sky_horizon: String,
    /// Colour of light bouncing up from the ground.
    pub ground: String,
    pub ambient_intensity: f32,
    /// 0 = no ambient occlusion, 1 = full.
    pub ao_strength: f32,
    /// Distance haze per metre. 0 disables it.
    pub fog_density: f32,
    /// Volumetric fog: how much light the air scatters per metre at height 0 (0 = off).
    /// Sun shafts and light cones come from this. 0.01–0.05 is subtle, 0.1+ is thick.
    pub volumetric: f32,
    /// Height in metres over which volumetric fog thins out to a third.
    pub volumetric_height: f32,
    /// Tint of the fog (white = neutral).
    pub volumetric_color: String,
    /// 0 = light scatters evenly, 0.8 = strongly forward (bright shafts when facing the sun).
    pub volumetric_anisotropy: f32,
    /// 0 = smooth fog, 1 = patchy drifting fog.
    pub volumetric_noise: f32,
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            sun_dir: [-0.45, -0.8, -0.35],
            sun_color: "#fff1d6".into(),
            sun_intensity: 3.2,
            sun_softness: 0.02,
            shadow_samples: 2,
            sky_zenith: "#3f7fd9".into(),
            sky_horizon: "#bcd9f2".into(),
            ground: "#6b6257".into(),
            ambient_intensity: 0.9,
            ao_strength: 0.85,
            fog_density: 0.006,
            volumetric: 0.0,
            volumetric_height: 6.0,
            volumetric_color: "#ffffff".into(),
            volumetric_anisotropy: 0.6,
            volumetric_noise: 0.5,
        }
    }
}

/// A water surface: one horizontal plane with small waves, refraction, reflections,
/// caustics and foam. Dynamic bodies lighter than water (density < 1000) float on it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Water {
    /// Height of the surface in metres.
    pub level: f32,
    /// `[min_x, min_z, max_x, max_z]` in metres. `None` = the surface goes on forever.
    pub area: Option<[f32; 4]>,
    /// Colour of deep water.
    pub color: String,
    /// Colour of shallow, lit water.
    pub shallow: String,
    /// Metres light travels through the water before most of it is gone. Higher = clearer.
    pub clarity: f32,
    /// Wave height in metres (0 = still).
    pub waves: f32,
    /// Length of the longest wave in metres.
    pub wave_length: f32,
}

impl Default for Water {
    fn default() -> Self {
        Self {
            level: 0.0,
            area: None,
            color: "#06303c".into(),
            shallow: "#2a8f86".into(),
            clarity: 5.0,
            waves: 0.05,
            wave_length: 5.0,
        }
    }
}

impl Water {
    /// True if `(x, z)` is inside the water's area.
    pub fn covers(&self, x: f32, z: f32) -> bool {
        self.area.is_none_or(|a| x >= a[0] && x <= a[2] && z >= a[1] && z <= a[3])
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Style {
    /// Ink line strength along silhouettes and creases (0 = off).
    pub outline: f32,
    /// Lines multiply the colour underneath by this, so they stay tinted by the surface.
    pub outline_color: String,
    /// Number of brightness steps per channel (0 = smooth shading).
    pub posterize: f32,
    /// 1 = unchanged, 0 = greyscale, >1 = more vivid.
    pub saturation: f32,
    /// 1 = unchanged, >1 = punchier.
    pub contrast: f32,
    pub vignette: f32,
    /// Random per-voxel brightness variation (0..1).
    pub voxel_jitter: f32,
    /// Darkening along each voxel's edges, which shows the grid (0..1).
    pub grid: f32,
    /// Brightness multiplier before tone mapping.
    pub exposure: f32,
    /// 0 = fixed exposure, 1 = adapts to the scene like an eye (dark rooms get brighter).
    pub auto_exposure: f32,
    /// 0 = ACES (filmic, punchy), 1 = AgX (softer highlights, truer colours).
    pub tonemap: f32,
    /// Rounds off exposed voxel edges. Width of the rounding in voxels (0 = sharp cubes, max 0.5).
    pub bevel: f32,
    /// Colour that shadowed areas lean towards. White = neutral shadows.
    pub shadow_tint: String,
    /// Blurs the top and bottom of the screen like a photo of a miniature (0 = off).
    pub tilt_shift: f32,
    /// Soft glow that spreads from bright areas (0 = off, 0.3 = natural, 1 = dreamy).
    pub bloom: f32,
    /// Horizontal lens streaks from bright lights, like an anamorphic film lens (0 = off).
    pub anamorphic: f32,
    /// Colour of the anamorphic streaks.
    pub anamorphic_color: String,
    /// Ghost reflections of bright lights across the lens (0 = off).
    pub lens_flare: f32,
    /// Colour fringes towards the screen edges (0 = off, 1 = strong).
    pub chromatic: f32,
    /// Film-like grain over the final image (0 = off).
    pub grain: f32,
    /// Crisps up the image after anti-aliasing (0 = off, 1 = strong).
    pub sharpen: f32,
    /// Temporal anti-aliasing: smooth edges and clean up noisy shadows and fog (1 = on, 0 = off).
    pub taa: f32,
    /// Screen-space reflections on shiny surfaces and water (1 = on, 0 = sky only).
    pub ssr: f32,
    /// Size of the dot drawn at the centre of the screen, in pixels (0 = none).
    pub crosshair: f32,
    /// Fraction of the window's resolution the 3D image is rendered at, then upscaled
    /// (1 = native, 0.75 ≈ 1.8× fewer pixels, 0.5 = 4× fewer). The UI stays sharp.
    pub render_scale: f32,
    /// Debug view instead of the picture: 0 = off, 1 = lit scene without fog or haze,
    /// 2 = normals, 3 = volumetric fog light only, 4 = distance.
    pub debug: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            outline: 0.0,
            outline_color: "#1b1622".into(),
            posterize: 0.0,
            saturation: 1.0,
            contrast: 1.0,
            vignette: 0.25,
            voxel_jitter: 0.08,
            grid: 0.12,
            exposure: 1.0,
            auto_exposure: 0.0,
            tonemap: 0.0,
            bevel: 0.0,
            shadow_tint: "#ffffff".into(),
            tilt_shift: 0.0,
            bloom: 0.25,
            anamorphic: 0.0,
            anamorphic_color: "#6f9cff".into(),
            lens_flare: 0.0,
            chromatic: 0.0,
            grain: 0.0,
            sharpen: 0.25,
            taa: 1.0,
            ssr: 1.0,
            crosshair: 0.0,
            render_scale: 1.0,
            debug: 0.0,
        }
    }
}
