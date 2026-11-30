// Prepended to every shader except bricks.wgsl. `Globals` must match render.rs field for field.

struct Globals {
    view_proj: mat4x4f,      // jittered when TAA is on
    inv_view_proj: mat4x4f,
    prev_view_proj: mat4x4f, // last frame, without jitter
    cam_pos: vec4f,          // xyz, w = time in seconds
    screen: vec4f,           // width, height, 1/width, 1/height
    frame: vec4f,            // jitter x, jitter y (pixels), frame index, seconds since last frame
    misc: vec4f,             // TAA blend (1 = no history), light count, 1 = reset exposure, voxel size
    to_sun: vec4f,           // xyz = unit vector towards the sun, w = sun angular radius
    sun_color: vec4f,        // rgb * intensity, w = shadow sample count
    sky_zenith: vec4f,       // rgb, w = ambient intensity
    sky_horizon: vec4f,      // rgb, w = haze density
    ground: vec4f,           // rgb, w = ao strength
    occ_origin: vec4f,       // xyz = world position of the occupancy grid corner, w = cell size
    occ_dims: vec4f,         // xyz = grid size in voxels, w = number of mip levels
    fog: vec4f,              // volumetric density, height, anisotropy, noise
    fog_color: vec4f,        // rgb, w = 1 when the volumetric pass ran this frame
    water: vec4f,            // level, clarity, wave height, wave length
    water_area: vec4f,       // min x, min z, max x, max z
    water_deep: vec4f,       // rgb, w = 1 if there is water
    water_shallow: vec4f,    // rgb, w = 1 if the camera is under water
    style_a: vec4f,          // outline, posterize, saturation, vignette
    style_b: vec4f,          // voxel jitter, grid, exposure, contrast
    style_c: vec4f,          // bevel, tilt shift, bloom, grain
    style_d: vec4f,          // anamorphic, lens flare, chromatic aberration, sharpen
    style_e: vec4f,          // auto exposure, tonemap, ssr, crosshair size
    anamorphic_color: vec4f, // rgb
    outline_color: vec4f,    // rgb, w = angle one pixel covers (radians)
    shadow_tint: vec4f,      // rgb, w = debug view (see Style::debug)
    output: vec4f,           // final image size: width, height, 1/width, 1/height (screen = output × render scale)
}

// Must match `LightGpu` in render.rs.
struct Light {
    pos_range: vec4f, // xyz, w = range
    color: vec4f,     // rgb * intensity, w = 1 if it casts shadows
    dir_cone: vec4f,  // xyz = spot direction, w = cos(outer angle), -2 for point lights
    extra: vec4f,     // x = cos(inner angle), y = volumetric strength
}

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var palette: texture_2d<f32>; // row 0 = linear colour, row 1 = roughness, metallic, emissive
@group(0) @binding(2) var occ: texture_3d<f32>;
@group(0) @binding(3) var lin: sampler;              // linear, clamp to edge
@group(0) @binding(4) var<storage, read> lights: array<Light>;

const PI = 3.14159265;

fn hash13(p: vec3f) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}

// Interleaved gradient noise: well spread per pixel, changes every frame (TAA averages it).
fn ign(px: vec2f) -> f32 {
    let p = px + vec2f(5.588238, 3.137) * (g.frame.z % 64.0);
    return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715))));
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

// Sky without the sun disc.
fn sky_base(rd: vec3f) -> vec3f {
    let up = clamp(rd.y, -1.0, 1.0);
    var c = mix(g.sky_horizon.rgb, g.sky_zenith.rgb, pow(max(up, 0.0), 0.55));
    c = mix(c, g.ground.rgb, smoothstep(0.0, -0.35, up));
    let s = max(dot(rd, g.to_sun.xyz), 0.0);
    return c + g.sun_color.rgb * (pow(s, 64.0) * 0.25 + pow(s, 6.0) * 0.03);
}

fn sky(rd: vec3f) -> vec3f {
    let s = dot(rd, g.to_sun.xyz);
    let disc = smoothstep(cos(g.to_sun.w + 0.012), cos(g.to_sun.w + 0.004), s);
    return sky_base(rd) + g.sun_color.rgb * disc * 4.0;
}

// Average light arriving from the sky onto a surface facing `n`.
fn sky_irradiance(n: vec3f) -> vec3f {
    let sky_light = mix(g.sky_horizon.rgb, g.sky_zenith.rgb, 0.5);
    return mix(g.ground.rgb * 0.5, sky_light, n.y * 0.5 + 0.5) * g.sky_zenith.w;
}

// One triangle that covers the screen.
fn fullscreen(vi: u32) -> vec4f {
    let p = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

fn px_to_ndc(px: vec2f) -> vec2f {
    return vec2f(px.x * g.screen.z * 2.0 - 1.0, 1.0 - px.y * g.screen.w * 2.0);
}

// World-space view ray through a pixel position (in pixels).
fn pixel_ray(px: vec2f) -> vec3f {
    let far = g.inv_view_proj * vec4f(px_to_ndc(px), 1.0, 1.0);
    return normalize(far.xyz / far.w - g.cam_pos.xyz);
}

// World position of a pixel given its depth-buffer value.
fn world_at(px: vec2f, depth: f32) -> vec3f {
    let w = g.inv_view_proj * vec4f(px_to_ndc(px), depth, 1.0);
    return w.xyz / w.w;
}

// Screen position (0..1, y down) of a world point, and whether it is in front of the camera.
fn to_screen(p: vec3f) -> vec3f {
    let c = g.view_proj * vec4f(p, 1.0);
    if c.w <= 1e-4 {
        return vec3f(-1.0, -1.0, 0.0);
    }
    let ndc = c.xy / c.w;
    return vec3f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5, 1.0);
}

// 1 if the ray reaches `max_dist` without hitting anything solid, else 0. Walks the
// occupancy mip pyramid: big steps through empty space, fine steps near surfaces.
// `min_level` > 0 treats coarse cells as solid: blurrier but much cheaper (used for fog).
fn visible(ro: vec3f, rd_in: vec3f, max_dist: f32, min_level: i32, max_iter: i32) -> f32 {
    let vs = g.occ_origin.w;
    let dims = g.occ_dims.xyz;
    let top = i32(g.occ_dims.w) - 1;
    let rd = select(rd_in, vec3f(1e-6), abs(rd_in) < vec3f(1e-6));
    let inv = 1.0 / rd;
    let p = (ro - g.occ_origin.xyz) / vs;
    let t_max = max_dist / vs;
    var t = 0.0;
    var lvl = min_level;
    for (var i = 0; i < max_iter; i++) {
        let q = p + rd * t;
        if any(q < vec3f(0.0)) || any(q >= dims) {
            return 1.0;
        }
        let cs = f32(1 << u32(lvl));
        let c = floor(q / cs);
        if textureLoad(occ, vec3i(c), lvl).r > 0.0 {
            if lvl <= min_level {
                return 0.0;
            }
            lvl -= 1;
            continue;
        }
        let far_corner = (c + step(vec3f(0.0), rd)) * cs;
        let tx = (far_corner - p) * inv;
        t = min(min(tx.x, tx.y), tx.z) + 0.002 * cs;
        if t > t_max {
            return 1.0;
        }
        lvl = min(lvl + 1, top);
    }
    return 1.0;
}

fn has_water() -> bool {
    return g.water_deep.w > 0.5;
}

fn water_covers(xz: vec2f) -> bool {
    return all(xz >= g.water_area.xy) && all(xz <= g.water_area.zw);
}

fn under_water(p: vec3f) -> bool {
    return has_water() && p.y < g.water.x && water_covers(p.xz);
}

// Henyey-Greenstein phase function, scaled so that even scattering gives 1. Blended with
// even scattering and capped: a pure forward lobe turns shafts towards the sun into
// blinding pillars that run straight at the viewer.
fn phase_hg(cos_t: f32, aniso: f32) -> f32 {
    let g2 = aniso * aniso;
    let hg = (1.0 - g2) / pow(max(1.0 + g2 - 2.0 * aniso * cos_t, 1e-4), 1.5);
    return min(mix(1.0, hg, 0.65), 3.5);
}

// Light `i` arriving at `p`: rgb = colour * strength, w = distance to the light (0 = out of reach).
fn light_at(i: u32, p: vec3f) -> vec4f {
    let l = lights[i];
    let to = l.pos_range.xyz - p;
    let d2 = dot(to, to);
    let r = l.pos_range.w;
    if d2 > r * r {
        return vec4f(0.0);
    }
    let d = sqrt(d2);
    let window = pow(clamp(1.0 - pow(d / r, 4.0), 0.0, 1.0), 2.0);
    var strength = window / max(d2, 0.01);
    if l.dir_cone.w > -1.5 {
        let c = dot(-to / max(d, 1e-4), l.dir_cone.xyz);
        strength *= smoothstep(l.dir_cone.w, l.extra.x, c);
    }
    return vec4f(l.color.rgb * strength, max(d, 1e-4));
}

// --- Physically based shading (GGX). Diffuse is `albedo * light`, so specular gets the
// matching factor of PI. ---

fn d_ggx(nh: f32, a: f32) -> f32 {
    let a2 = a * a;
    let d = nh * nh * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

fn v_smith(nv: f32, nl: f32, a: f32) -> f32 {
    let a2 = a * a;
    let gv = nl * sqrt(nv * nv * (1.0 - a2) + a2);
    let gl = nv * sqrt(nl * nl * (1.0 - a2) + a2);
    return 0.5 / max(gv + gl, 1e-5);
}

fn fresnel(f0: vec3f, vh: f32) -> vec3f {
    return f0 + (1.0 - f0) * pow(1.0 - vh, 5.0);
}

// Light reflected towards `v` from a light arriving along `l`, per unit of incoming light
// (multiply by the light and by n·l).
fn brdf(n: vec3f, v: vec3f, l: vec3f, rough: f32, f0: vec3f, diffuse: vec3f) -> vec3f {
    let h = normalize(v + l);
    let nh = max(dot(n, h), 0.0);
    let nv = max(dot(n, v), 1e-4);
    let nl = max(dot(n, l), 1e-4);
    let a = max(rough * rough, 0.002);
    let f = fresnel(f0, max(dot(v, h), 0.0));
    let spec = d_ggx(nh, a) * v_smith(nv, nl, a) * f;
    return (1.0 - f) * diffuse + PI * spec;
}

// Share of the environment that a surface reflects (split-sum approximation).
fn env_brdf(f0: vec3f, rough: f32, nv: f32) -> vec3f {
    let c0 = vec4f(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4f(1.0, 0.0425, 1.04, -0.04);
    let r = rough * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    let ab = vec2f(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

// Bright moving lines of light that ripples focus onto things under water.
fn caustics(p: vec2f, t: f32) -> f32 {
    let q = p * 1.3;
    var i = q;
    var c = 1.0;
    let inten = 0.005;
    for (var n = 0; n < 4; n++) {
        let tt = t * 0.7 * (1.0 - 3.5 / f32(n + 1));
        i = q + vec2f(cos(tt - i.x) + sin(tt + i.y), sin(tt - i.y) + cos(tt + i.x));
        c += 1.0 / length(vec2f(q.x / (sin(i.x + tt) / inten), q.y / (cos(i.y + tt) / inten)));
    }
    c /= 4.0;
    c = 1.17 - pow(c, 1.4);
    return clamp(pow(abs(c), 8.0), 0.0, 3.0);
}
