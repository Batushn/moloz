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
    clouds: vec4f,           // coverage, density, base altitude, thickness (coverage 0 = no clouds)
    clouds_b: vec4f,         // drift x, drift z (metres), shape scale, ray-march quality (0 = flat clouds only)
    weather: vec4f,          // wetness, snow cover, rain, snowfall
    flash: vec4f,            // xyz = direction lightning lights the scene from, w = brightness
    wind: vec4f,             // xyz = wind in m/s, w = 1 when reflections are traced through the occupancy grid
    gi: vec4f,               // probe grid size xyz, w = bounce strength (0 = GI off)
    gi_grid: vec4f,          // xyz = position of probe (0,0,0), w = spacing in metres
    gi_update: vec4f,        // rays per probe, probes updated every Nth frame, blend weight, 1 = update every probe
    precip: vec4f,           // raindrops drawn, snowflakes drawn, 1 = restart clouds, 1 = pixel-art mode
    lens: vec4f,             // depth of field strength, focus distance (0 = auto), letterbox aspect, unused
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
@group(0) @binding(5) var noise_tex: texture_3d<f32>; // tiling cloud noise: r = Perlin-Worley, gba = Worley octaves
@group(0) @binding(6) var wrap: sampler;               // linear, repeat
@group(0) @binding(7) var probes: texture_3d<f32>;     // GI: face f of probe c at (c.x, c.y, c.z + f * size.z); a = valid
@group(0) @binding(8) var shelter: texture_2d<f32>;    // per occupancy column: index of the top solid cell + 1 (0 = open sky)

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
// A ray that runs out of steps counts as reaching (see `visible_or`).
fn visible(ro: vec3f, rd_in: vec3f, max_dist: f32, min_level: i32, max_iter: i32) -> f32 {
    return visible_or(ro, rd_in, max_dist, min_level, max_iter, 1.0);
}

// `visible`, saying `undecided` when the ray runs out of steps before reaching anything.
// Fog uses 0 there: deep inside closed rooms a short ray would otherwise "see" the sun.
fn visible_or(ro: vec3f, rd_in: vec3f, max_dist: f32, min_level: i32, max_iter: i32, undecided: f32) -> f32 {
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
    return undecided;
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

// --- Ray tracing through the occupancy grid ---

struct Hit {
    t: f32,      // distance along the ray, < 0 = nothing hit
    n: vec3f,    // face that was hit (axis-aligned)
    mat: u32,    // material id (palette row)
}

// Like `visible`, but returns what the ray hit: distance, face normal and material. A ray
// that starts inside something solid reports no hit. `coarse` = 1 treats 2×2×2 blocks of
// cells as solid once the ray is a few cells away (about half the steps; for GI).
fn trace(ro: vec3f, rd_in: vec3f, max_dist: f32, max_iter: i32, coarse: i32) -> Hit {
    var hit = Hit(-1.0, vec3f(0.0), 0u);
    let vs = g.occ_origin.w;
    let dims = g.occ_dims.xyz;
    let top = i32(g.occ_dims.w) - 1;
    let rd = select(rd_in, vec3f(1e-6), abs(rd_in) < vec3f(1e-6));
    let inv = 1.0 / rd;
    let p = (ro - g.occ_origin.xyz) / vs;
    let t_max = max_dist / vs;
    var t = 0.0;
    var lvl = 0;
    var axis = -1;
    var floor_lvl = 0;
    for (var i = 0; i < max_iter; i++) {
        let q = p + rd * t;
        if any(q < vec3f(0.0)) || any(q >= dims) {
            return hit;
        }
        if coarse > 0 && t > 3.0 {
            floor_lvl = 1;
        }
        let cs = f32(1 << u32(lvl));
        let c = floor(q / cs);
        let v = textureLoad(occ, vec3i(c), lvl).r;
        if v > 0.0 {
            if lvl <= floor_lvl {
                if axis >= 0 {
                    hit.t = t * vs;
                    let s = -sign(rd);
                    hit.n = select(select(vec3f(0.0, 0.0, s.z), vec3f(0.0, s.y, 0.0), axis == 1), vec3f(s.x, 0.0, 0.0), axis == 0);
                    if lvl == 0 {
                        hit.mat = u32(round(v * 255.0));
                    } else {
                        // A 2×2×2 block: take the material of the first solid cell in it.
                        for (var k = 0; k < 8; k++) {
                            let m = textureLoad(occ, vec3i(c) * 2 + vec3i(k & 1, (k >> 1) & 1, (k >> 2) & 1), 0).r;
                            if m > 0.0 {
                                hit.mat = u32(round(m * 255.0));
                                break;
                            }
                        }
                    }
                }
                return hit;
            }
            lvl -= 1;
            continue;
        }
        let far_corner = (c + step(vec3f(0.0), rd)) * cs;
        let tx = (far_corner - p) * inv;
        let tm = min(min(tx.x, tx.y), tx.z);
        axis = select(select(2, 1, tm == tx.y), 0, tm == tx.x);
        t = tm + 0.002 * cs;
        if t > t_max {
            return hit;
        }
        lvl = min(lvl + 1, top);
    }
    return hit;
}

// Index of the top solid cell + 1 in the occupancy column under `p` (0 = nothing above ground).
fn sky_open(p: vec3f) -> f32 {
    let c = (p - g.occ_origin.xyz) / g.occ_origin.w;
    if any(c.xz < vec2f(0.0)) || any(c.xz >= g.occ_dims.xz) {
        return 1.0;
    }
    let top = textureLoad(shelter, vec2i(c.xz), 0).r;
    return select(0.0, 1.0, c.y >= top - 0.02);
}

// --- Sky and clouds ---

fn remap(v: f32, lo: f32, hi: f32) -> f32 {
    return clamp((v - lo) / max(hi - lo, 1e-4), 0.0, 1.0);
}

// The sky dome's colour without the sun (what lights things from all around).
fn sky_dome(rd: vec3f) -> vec3f {
    let up = clamp(rd.y, -1.0, 1.0);
    let c = mix(g.sky_horizon.rgb, g.sky_zenith.rgb, pow(max(up, 0.0), 0.55));
    return mix(c, g.ground.rgb, smoothstep(0.0, -0.35, up));
}

// Weather map: how cloudy the sky is above a spot (0..1), drifting with the wind.
fn cloud_coverage(xz: vec2f) -> f32 {
    let c = g.clouds.x;
    if c <= 0.0 {
        return 0.0;
    }
    let uv = (xz + g.clouds_b.xy) / (g.clouds_b.z * 14000.0);
    let a = textureSampleLevel(noise_tex, wrap, vec3f(uv, 0.37), 0.0).r;
    let b = textureSampleLevel(noise_tex, wrap, vec3f(uv * 3.3 + 0.21, 0.71), 0.0).g;
    let n = a * 0.72 + b * 0.28;
    let th = mix(0.78, 0.18, c);
    return max(smoothstep(th, th + 0.22, n), smoothstep(0.88, 1.0, c));
}

// Cloud density at `p` (h01 = height inside the layer, 0..1); `detail` adds the fine erosion.
fn cloud_density(p: vec3f, h01: f32, detail: bool) -> f32 {
    return cloud_density_at(p, h01, detail, cloud_coverage(p.xz));
}

// The same with the weather map's coverage already known (it changes over kilometres).
fn cloud_density_at(p: vec3f, h01: f32, detail: bool, cov: f32) -> f32 {
    if cov <= 0.002 || h01 <= 0.0 || h01 >= 1.0 {
        return 0.0;
    }
    // Rounded bottoms; sparse clouds stay low, dense ones tower.
    let top = mix(0.45, 1.0, cov);
    let profile = smoothstep(0.0, 0.1, h01) * smoothstep(top, top * 0.45, h01);
    let q = (p + vec3f(g.clouds_b.x, 0.0, g.clouds_b.y)) / (g.clouds_b.z * 2400.0);
    let s = textureSampleLevel(noise_tex, wrap, q, 0.0);
    let worley = s.g * 0.625 + s.b * 0.25 + s.a * 0.125;
    let base = remap(s.r, -(1.0 - worley) * 0.9, 1.0);
    var d = remap(base * profile, 1.0 - cov, 1.0) * cov;
    if detail && d > 0.0 {
        let e = textureSampleLevel(noise_tex, wrap, q * 6.1 + vec3f(0.0, g.cam_pos.w * 0.002, 0.0), 0.0);
        let fine = e.g * 0.625 + e.b * 0.25 + e.a * 0.125;
        d = remap(d, fine * mix(0.35, 0.15, h01), 1.0);
    }
    return d;
}

// Extinction per metre for density 1.
fn cloud_sigma() -> f32 {
    return 0.03 * g.clouds.y;
}

// Share of sunlight that gets through the clouds to `p` (cheap: one look at the layer).
fn cloud_shadow(p: vec3f) -> f32 {
    if g.clouds.x <= 0.0 {
        return 1.0;
    }
    let L = g.to_sun.xyz;
    let mid = g.clouds.z + g.clouds.w * 0.3;
    let q = p + L * (mid - p.y) / max(L.y, 0.08);
    let d = cloud_density(q, 0.3, false);
    return mix(1.0, exp(-d * cloud_sigma() * g.clouds.w * 0.35), 0.93);
}

// Light colour of a cloud lit from above and around (used by the cheap clouds).
fn cloud_light(d: f32) -> vec3f {
    let amb = sky_dome(vec3f(0.0, 1.0, 0.0)) * g.sky_zenith.w * 1.1 + vec3f(0.75, 0.8, 1.0) * g.flash.w * 2.0;
    let sun = g.sun_color.rgb * max(g.to_sun.y, 0.05) * 0.9 * exp(-d * 2.5);
    return amb * (1.0 - d * 0.4) + sun;
}

// Clouds the cheap way, for reflections and GI rays: one density look-up where the ray
// crosses the layer. rgb = light from the clouds, a = how much of the sky behind shows.
fn clouds_flat(rd: vec3f) -> vec4f {
    if g.clouds.x <= 0.0 || rd.y <= 0.01 {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }
    let mid = g.clouds.z + g.clouds.w * 0.3;
    let t = (mid - g.cam_pos.y) / rd.y;
    let p = g.cam_pos.xyz + rd * t;
    let d = cloud_density(p, 0.3, false);
    let od = d * cloud_sigma() * g.clouds.w * 0.5 / pow(rd.y, 0.4);
    let fade = exp(-t * 0.00004);
    let a = (1.0 - exp(-od)) * fade;
    return vec4f(cloud_light(clamp(od * 0.05, 0.0, 1.0)) * a, 1.0 - a);
}

// What the sky looks like in direction `rd` with the cheap clouds (no sun disc).
fn sky_cheap(rd: vec3f) -> vec3f {
    let c = clouds_flat(rd);
    return sky_base(rd) * c.a + c.rgb;
}

// --- Global illumination probes ---

fn probe_texel(c: vec3i, f: i32) -> vec4f {
    return textureLoad(probes, vec3i(c.x, c.y, c.z + f * i32(g.gi.z)), 0);
}

// Light arriving at a surface facing `n` at `p` (the surface point itself), from the 8
// probes around it. Probes behind the surface are ignored, which keeps light from leaking
// through walls and floors.
fn gi_irradiance(p: vec3f, n: vec3f) -> vec3f {
    let spacing = g.gi_grid.w;
    let size = vec3i(g.gi.xyz);
    let sp = p + n * spacing * 0.4;
    let gp = clamp((sp - g.gi_grid.xyz) / spacing, vec3f(0.0), g.gi.xyz - 1.001);
    let base = vec3i(floor(gp));
    let f = gp - vec3f(base);
    let nn = n * n;
    let fx = select(1, 0, n.x >= 0.0);
    let fy = select(3, 2, n.y >= 0.0);
    let fz = select(5, 4, n.z >= 0.0);
    var sum = vec3f(0.0);
    var wsum = 0.0;
    for (var k = 0; k < 8; k++) {
        let o = vec3i(k & 1, (k >> 1) & 1, (k >> 2) & 1);
        let c = min(base + o, size - 1);
        let tri = select(1.0 - f, f, o == vec3i(1));
        let dir = normalize(g.gi_grid.xyz + vec3f(c) * spacing - p + n * 1e-3);
        var w = tri.x * tri.y * tri.z * (smoothstep(-0.25, 0.35, dot(dir, n)) + 0.003);
        var e = vec4f(0.0);
        if nn.x > 0.01 {
            e += probe_texel(c, fx) * nn.x;
        }
        if nn.y > 0.01 {
            e += probe_texel(c, fy) * nn.y;
        }
        if nn.z > 0.01 {
            e += probe_texel(c, fz) * nn.z;
        }
        sum += e.rgb * w;
        wsum += e.a * w;
    }
    if wsum < 1e-4 {
        return sky_irradiance(n) * 0.3;
    }
    return sum / wsum;
}

// One face of the probe grid, trilinearly filtered (cheap: for fog and blurry reflections).
fn gi_face(p: vec3f, f: i32) -> vec4f {
    let gp = clamp((p - g.gi_grid.xyz) / g.gi_grid.w, vec3f(0.0), g.gi.xyz - 1.0);
    let uvw = vec3f((gp.xy + 0.5) / g.gi.xy, (gp.z + 0.5 + f32(f) * g.gi.z) / (g.gi.z * 6.0));
    return textureSampleLevel(probes, lin, uvw, 0.0);
}

// Light arriving from around direction `d` at `p`, from the filtered probes.
fn gi_fast(p: vec3f, d: vec3f) -> vec3f {
    let dd = d * d;
    let e = gi_face(p, select(1, 0, d.x >= 0.0)) * dd.x + gi_face(p, select(3, 2, d.y >= 0.0)) * dd.y + gi_face(p, select(5, 4, d.z >= 0.0)) * dd.z;
    if e.a < 1e-3 {
        return sky_irradiance(d) * 0.3;
    }
    return e.rgb / e.a;
}

// Light leaving a surface found by a traced ray (diffuse only): sun, bounce, glow.
// `level` > 0 traces the shadow through coarser cells (cheaper, softer; fine for GI).
fn shade_hit(hp: vec3f, n: vec3f, mat: u32, shadows: bool, level: i32) -> vec3f {
    let alb = textureLoad(palette, vec2i(i32(mat), 0), 0).rgb;
    let props = textureLoad(palette, vec2i(i32(mat), 1), 0);
    let L = g.to_sun.xyz;
    let ndl = max(dot(n, L), 0.0);
    var sun = vec3f(0.0);
    if ndl > 0.0 {
        var vis = cloud_shadow(hp);
        if shadows && vis > 0.01 {
            vis *= visible(hp + n * g.occ_origin.w * (0.6 + f32(level) * 1.5), L, 80.0, level, 96);
        }
        sun = g.sun_color.rgb * ndl * vis;
    }
    var indirect: vec3f;
    if g.gi.w > 0.0 {
        indirect = gi_fast(hp + n * g.gi_grid.w * 0.4, n);
    } else {
        indirect = sky_irradiance(n);
    }
    return alb * (1.0 - props.y) * (sun + indirect) + alb * props.z;
}

// Rings spreading where raindrops land on a puddle or water: a tilt (x, z) for the normal.
fn rain_ripples(xz: vec2f, t: f32) -> vec2f {
    var acc = vec2f(0.0);
    for (var layer = 0; layer < 3; layer++) {
        let q = xz * 3.5 + vec2f(f32(layer) * 0.37, f32(layer) * 0.71);
        let id = floor(q);
        let h = hash13(vec3f(id, f32(layer) * 7.0));
        let age = fract(t * 1.3 + h);
        let centre = vec2f(hash13(vec3f(id, 3.1 + f32(layer))), hash13(vec3f(id, 5.7 + f32(layer)))) * 0.6 + 0.2;
        let to = fract(q) - centre;
        let d = length(to);
        let r = age * 0.42;
        let ring = sin((d - r) * 55.0) * smoothstep(0.06, 0.0, abs(d - r)) * (1.0 - age);
        acc += to / max(d, 1e-3) * ring;
    }
    return acc * 0.22 * g.weather.z;
}
