// Volumetric fog at half resolution: marches each view ray through the air (or the water,
// when the camera is under it) and adds up light scattered towards the camera from the sun
// (shadowed through the occupancy grid, which makes light shafts), the sky, and every light.
// Output: rgb = light added, a = how much of the scene behind still shows through.

@group(1) @binding(0) var t_depth: texture_depth_2d;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

fn noise3(p: vec3f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = mix(hash13(i), hash13(i + vec3f(1.0, 0.0, 0.0)), u.x);
    let b = mix(hash13(i + vec3f(0.0, 1.0, 0.0)), hash13(i + vec3f(1.0, 1.0, 0.0)), u.x);
    let c = mix(hash13(i + vec3f(0.0, 0.0, 1.0)), hash13(i + vec3f(1.0, 0.0, 1.0)), u.x);
    let d = mix(hash13(i + vec3f(0.0, 1.0, 1.0)), hash13(i + vec3f(1.0, 1.0, 1.0)), u.x);
    return mix(mix(a, b, u.y), mix(c, d, u.y), u.z);
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let full = vec2i(frag.xy * 2.0);
    let size = vec2i(g.screen.xy);
    let fpx = vec2f(clamp(full, vec2i(0), size - 1)) + 0.5;
    let depth = textureLoad(t_depth, clamp(full, vec2i(0), size - 1), 0);
    let rd = pixel_ray(fpx);
    let cam = g.cam_pos.xyz;
    var max_d = 140.0;
    if depth < 1.0 {
        max_d = min(length(world_at(fpx, depth) - cam), max_d);
    }
    let under = g.water_shallow.w > 0.5;
    if has_water() && !under && rd.y < 0.0 {
        // Above water, the air ends at the surface; the water shader handles what is below.
        let tw = (g.water.x - cam.y) / rd.y;
        if tw > 0.0 && water_covers((cam + rd * tw).xz) {
            max_d = min(max_d, tw);
        }
    }

    // Short rays (looking at something close) need fewer samples.
    let steps = i32(clamp(max_d / 2.5, 8.0, 20.0));
    // Ordered 4×4 dither, shifted every frame: an even pattern that the blur in
    // composite.wgsl and TAA smooth away, instead of random speckle.
    let b = vec2u(frag.xy) % 4u;
    let bayer = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    var bv = bayer;
    let jitter = fract((bv[b.y * 4u + b.x] + 0.5) / 16.0 + g.frame.z * 0.618034);
    let L = g.to_sun.xyz;
    let phase_sun = phase_hg(dot(rd, L), select(g.fog.z, 0.3, under));
    let flat_ambient = sky_irradiance(vec3f(0.0, 1.0, 0.0)) * 0.3;
    let count = u32(g.misc.y);
    var transmit = 1.0;
    var light = vec3f(0.0);
    var prev = 0.0;
    for (var i = 0; i < steps; i++) {
        let f = (f32(i) + jitter) / f32(steps);
        let d = max_d * f * f;
        let ds = d - prev;
        prev = d;
        let p = cam + rd * d;

        var dens: f32;
        var tint: vec3f;
        if under {
            if p.y > g.water.x {
                break;
            }
            dens = 0.6 / g.water.y;
            tint = g.water_shallow.rgb * 0.08;
        } else {
            dens = g.fog.x * exp(-max(p.y, 0.0) / max(g.fog.y, 0.1) * 1.1);
            let drift = vec3f(g.cam_pos.w * 0.25, g.cam_pos.w * 0.05, g.cam_pos.w * 0.12);
            let n = noise3(p * 0.3 + drift) * 0.65 + noise3(p * 0.9 - drift * 1.7) * 0.35;
            dens *= mix(1.0, n * 2.0, g.fog.w);
            tint = g.fog_color.rgb;
        }
        if dens < 1e-6 {
            continue;
        }

        var sun_vis = cloud_shadow(p);
        if sun_vis > 0.02 {
            sun_vis *= visible_or(p, L, 40.0, 2, 32, 0.0);
        }
        // Fog in a dark room is lit by the room, not by the open sky.
        var ambient = flat_ambient;
        if g.gi.w > 0.0 {
            let up = gi_face(p, 2);
            if up.a > 1e-3 {
                ambient = up.rgb / up.a * 0.3;
            }
        }
        if under {
            sun_vis *= exp(-(g.water.x - p.y) / g.water.y * 2.0);
        }
        var s = g.sun_color.rgb * sun_vis * phase_sun + ambient;
        for (var j = 0u; j < count; j++) {
            let strength = lights[j].extra.y;
            if strength <= 0.0 {
                continue;
            }
            let li = light_at(j, p);
            if li.w <= 0.0 {
                continue;
            }
            var vis = 1.0;
            // Shadow rays only where this light adds something visible.
            if lights[j].color.w > 0.5 && luma(li.rgb) * strength > 0.004 / max(dens, 1e-4) * 0.01 {
                // Lights with shadows cast them through the fog too: beams cut by pillars
                // and by whoever stands in them.
                vis = visible(p, (lights[j].pos_range.xyz - p) / li.w, max(li.w - g.occ_origin.w * 2.0, 0.0), 1, 32);
            }
            s += li.rgb * strength * vis;
        }
        let step_transmit = exp(-dens * ds);
        light += transmit * s * tint * (1.0 - step_transmit);
        transmit *= step_transmit;
        if transmit < 0.01 {
            break;
        }
    }
    return vec4f(light, transmit);
}
