// Volumetric clouds at a quarter of the resolution. Each frame marches every pixel's ray
// through the cloud layer (a shell around a small planet, so the layer curves down to the
// horizon) with a different jitter, and blends the result into last frame's, reprojected
// by direction (clouds are far enough to count as infinitely far). Output: rgb = light the
// clouds send towards the camera, a = how much of the sky behind them still shows.
// lighting.wgsl lays it over the sky.

@group(1) @binding(0) var t_prev: texture_2d<f32>;

const PLANET = 60000.0;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

// Distances along `rd` from `ro` (relative to the planet centre) to a sphere of radius r:
// (near, far); far < 0 = no hit.
fn sphere(ro: vec3f, rd: vec3f, r: f32) -> vec2f {
    let b = dot(ro, rd);
    let c = dot(ro, ro) - r * r;
    let h = b * b - c;
    if h < 0.0 {
        return vec2f(-1.0);
    }
    let s = sqrt(h);
    return vec2f(-b - s, -b + s);
}

fn hg(cos_t: f32, k: f32) -> f32 {
    let k2 = k * k;
    return (1.0 - k2) / (4.0 * PI * pow(max(1.0 + k2 - 2.0 * k * cos_t, 1e-4), 1.5));
}

fn march(rd: vec3f, jitter: f32) -> vec4f {
    let base = g.clouds.z;
    let thick = g.clouds.w;
    let cam_h = max(g.cam_pos.y, 0.0);
    let ro = vec3f(0.0, PLANET + cam_h, 0.0);
    let inner = sphere(ro, rd, PLANET + base);
    let outer = sphere(ro, rd, PLANET + base + thick);
    if outer.y < 0.0 || rd.y < -0.02 {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }
    // From the camera below the layer: in at the base, out at the top (or the far horizon).
    let t0 = max(inner.y, 0.0);
    let t1 = min(outer.y, t0 + 36000.0);
    if t1 <= t0 {
        return vec4f(0.0, 0.0, 0.0, 1.0);
    }
    let quality = g.clouds_b.w;
    let steps = i32(mix(14.0, 28.0, clamp(quality, 0.0, 1.0)) * select(1.0, 1.7, quality > 1.5) * mix(1.25, 0.8, clamp(rd.y, 0.0, 1.0)));
    let light_steps = select(3, 4, quality > 1.5);
    let dt = (t1 - t0) / f32(steps);
    let L = g.to_sun.xyz;
    let mu = dot(rd, L);
    // Two lobes: a bright silver lining towards the sun, soft light the other way.
    let phase = mix(hg(mu, 0.75), hg(mu, -0.2), 0.35) * 4.0 * PI;
    let sigma = cloud_sigma();
    let amb_top = sky_dome(vec3f(0.0, 1.0, 0.0)) * g.sky_zenith.w * 1.15 + vec3f(0.7, 0.78, 1.0) * g.flash.w * 3.0;
    let amb_bottom = (sky_dome(vec3f(0.0, 0.2, 0.0)) * 0.45 + g.ground.rgb * 0.25) * g.sky_zenith.w;
    var transmit = 1.0;
    var light = vec3f(0.0);
    var t = t0 + dt * jitter;
    var empty = 0;
    for (var i = 0; i < steps; i++) {
        let world = g.cam_pos.xyz + rd * t;
        let local = ro + rd * t;
        let h01 = (length(local) - PLANET - base) / thick;
        // Cheap density first; the eroded one only inside clouds.
        let cov = cloud_coverage(world.xz);
        let rough = cloud_density_at(world, h01, false, cov);
        if rough > 0.0 {
            let d = cloud_density_at(world, h01, true, cov);
            if d > 0.0 {
                // Light towards the sun through the cloud, in growing steps.
                var od = 0.0;
                var ls = thick * 0.09;
                var lp = world;
                var lh = h01;
                for (var j = 0; j < light_steps; j++) {
                    lp += L * ls;
                    lh += L.y * ls / thick;
                    od += cloud_density_at(lp, clamp(lh, 0.0, 0.999), false, cov) * ls;
                    ls *= 2.2;
                }
                od *= sigma;
                // Multiple scattering: deeper octaves reach further, more evenly.
                let sun_e = exp(-od) + exp(-od * 0.25) * 0.4 + exp(-od * 0.06) * 0.15;
                let powder = 1.0 - exp(-d * sigma * 220.0);
                let amb = mix(amb_bottom, amb_top, clamp(h01, 0.0, 1.0)) * mix(0.6, 1.0, powder);
                let s = (g.sun_color.rgb * sun_e * phase * mix(0.55, 1.0, powder) + amb) * sigma * d;
                let ext = sigma * d;
                let step_t = exp(-ext * dt);
                light += transmit * (s - s * step_t) / max(ext, 1e-6);
                transmit *= step_t;
                if transmit < 0.01 {
                    break;
                }
            }
            empty = 0;
            t += dt;
        } else {
            // Empty air: stride a little further.
            empty += 1;
            t += dt * select(1.0, 2.0, empty > 2);
        }
        if t > t1 {
            break;
        }
    }
    // Far clouds fade into the haze near the horizon.
    let fade = exp(-t0 * 0.000055) * smoothstep(-0.02, 0.06, rd.y);
    return vec4f(light * fade, mix(1.0, transmit, fade));
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let centre_rd = pixel_ray(frag.xy * 4.0);

    // Reproject by direction: where this sky direction was on screen last frame.
    let far = g.cam_pos.xyz + centre_rd * 1e5;
    let clip = g.prev_view_proj * vec4f(far, 1.0);
    let uv = vec2f(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
    var alpha = 0.12;
    if g.misc.z > 0.5 || g.precip.z > 0.5 || clip.w <= 0.0 || any(uv < vec2f(0.0)) || any(uv > vec2f(1.0)) {
        alpha = 1.0;
    }
    let prev = textureSampleLevel(t_prev, lin, uv, 0.0);
    // Checkerboard: each pixel is marched every other frame; history covers the gaps.
    if alpha < 1.0 && ((u32(frag.x) + u32(frag.y) + u32(g.frame.z)) & 1u) == 1u {
        return prev;
    }

    // This quarter-resolution pixel covers 4×4 screen pixels; aim at a different one each time.
    let k = (u32(g.frame.z) / 2u) % 16u;
    let sub = vec2f(f32(k % 4u), f32(k / 4u)) + 0.5;
    let rd = pixel_ray(floor(frag.xy) * 4.0 + sub);
    let cur = march(rd, ign(frag.xy));
    return mix(prev, cur, min(alpha * 2.0, 1.0));
}
