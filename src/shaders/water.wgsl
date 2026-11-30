// The water surface: a grid around the camera moved by four Gerstner waves. Shows the
// scene below bent by the ripples and tinted by depth, reflections (screen-space, then
// sky), sun glitter that respects shadows, and foam where water meets solid things.
// Prepended with ssr.wgsl.

@group(1) @binding(0) var t_color: texture_2d<f32>; // the scene before water was drawn
@group(1) @binding(1) var t_dist: texture_2d<f32>;
@group(1) @binding(2) var ripple: texture_2d<f32>;  // rg = surface tilt, b = blotchy noise
@group(1) @binding(3) var rep: sampler;

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) rest: vec2f,
}

struct Wave {
    offset: vec3f,
    normal: vec3f,
}

fn waves(p: vec2f) -> Wave {
    var dirs = array<vec2f, 4>(vec2f(1.0, 0.3), vec2f(0.4, 1.0), vec2f(-0.7, 0.6), vec2f(0.8, -0.6));
    var lens = array<f32, 4>(1.0, 0.61, 0.37, 0.23);
    var amps = array<f32, 4>(1.0, 0.6, 0.35, 0.2);
    var offset = vec3f(0.0);
    var tangent = vec3f(1.0, 0.0, 0.0);
    var binormal = vec3f(0.0, 0.0, 1.0);
    for (var i = 0; i < 4; i++) {
        let d = normalize(dirs[i]);
        let wl = max(g.water.w * lens[i], 0.05);
        let k = 6.2831853 / wl;
        let a = g.water.z * amps[i];
        let steep = min(a * k, 0.8);
        let f = k * (dot(d, p) - sqrt(9.8 / k) * g.cam_pos.w);
        let s = sin(f);
        let c = cos(f);
        offset += vec3f(d.x * a * 0.6 * c, a * s, d.y * a * 0.6 * c);
        tangent += vec3f(-d.x * d.x * steep * 0.6 * s, d.x * steep * c, -d.x * d.y * steep * 0.6 * s);
        binormal += vec3f(-d.x * d.y * steep * 0.6 * s, d.y * steep * c, -d.y * d.y * steep * 0.6 * s);
    }
    return Wave(offset, normalize(cross(binormal, tangent)));
}

@vertex
fn vs(@location(0) grid: vec2f) -> VsOut {
    let rest = grid + floor(g.cam_pos.xz);
    let w = waves(rest);
    let world = vec3f(rest.x, g.water.x, rest.y) + w.offset;
    return VsOut(g.view_proj * vec4f(world, 1.0), world, rest);
}

fn dist_at(uv: vec2f) -> f32 {
    let d = textureLoad(t_dist, vec2i(clamp(uv, vec2f(0.0), vec2f(0.9999)) * g.screen.xy), 0).r;
    return select(d, 1e5, d <= 0.0);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    if !water_covers(in.world.xz) {
        discard;
    }
    let uv = in.clip.xy * g.screen.zw;
    let t = g.cam_pos.w;
    let under = g.water_shallow.w > 0.5;
    let to_cam = g.cam_pos.xyz - in.world;
    let dist = length(to_cam);
    let v = to_cam / dist;
    let w = waves(in.rest);

    // Fine ripples from two scrolling layers of the ripple texture, fading with distance.
    let r1 = textureSample(ripple, rep, in.world.xz * 0.11 + t * vec2f(0.021, 0.013)).rg * 2.0 - 1.0;
    let r2 = textureSample(ripple, rep, in.world.xz * 0.27 + t * vec2f(-0.03, 0.025)).rg * 2.0 - 1.0;
    let blotch = textureSample(ripple, rep, in.world.xz * 0.35 + t * vec2f(0.015, 0.02)).b;
    let detail = (r1 + r2 * 0.6) * 0.22 * (1.0 - smoothstep(10.0, 120.0, dist));
    var n = normalize(vec3f(w.normal.x + detail.x, w.normal.y, w.normal.z + detail.y));
    if g.weather.z > 0.0 && dist < 40.0 {
        let tilt = rain_ripples(in.world.xz, t) * 1.5 * (1.0 - dist / 40.0);
        n = normalize(n + vec3f(tilt.x, 0.0, tilt.y));
    }

    let opaque0 = dist_at(uv);
    let thick0 = max(opaque0 - dist, 0.0);
    let sun_vis = cloud_shadow(in.world);
    let light = g.sun_color.rgb * sun_vis * max(g.to_sun.y, 0.0) * 0.35 + sky_irradiance(vec3f(0.0, 1.0, 0.0));

    if under {
        // From below: the world above, wobbling; beyond the critical angle the surface
        // mirrors the dark water instead (total internal reflection).
        n = -n;
        let ruv = uv + n.xz * 0.03;
        let above = textureSampleLevel(t_color, lin, ruv, 0.0).rgb;
        let window = smoothstep(0.55, 0.75, abs(dot(n, v)));
        let col = mix(g.water_deep.rgb * light * 0.6, above, window);
        return vec4f(col, 1.0);
    }

    // What is below, bent by the surface. Ignore the bend where it would pick up something
    // in front of the water.
    var ruv = uv + n.xz * 0.05 * clamp(thick0 * 0.6, 0.0, 1.0) / (1.0 + dist * 0.04);
    if dist_at(ruv) < dist {
        ruv = uv;
    }
    let thick = max(dist_at(ruv) - dist, 0.0);
    let scene = textureSampleLevel(t_color, lin, ruv, 0.0).rgb;
    let absorb = exp(-thick / g.water.y * vec3f(1.6, 0.85, 0.6));
    let body = mix(g.water_shallow.rgb, g.water_deep.rgb, 1.0 - exp(-thick * 0.35)) * light;
    let below = scene * absorb + body * (1.0 - absorb);

    // Reflection.
    var r = reflect(-v, n);
    r.y = abs(r.y);
    var refl = env_fallback(in.world, vec3f(0.0, 1.0, 0.0), r, 0.0);
    if g.style_e.z > 0.5 {
        let hit = ssr(in.world + vec3f(0.0, 0.03, 0.0), r, in.clip.xy);
        refl = mix(refl, hit.rgb, hit.a);
    }
    let fres = 0.02 + 0.98 * pow(1.0 - clamp(dot(n, v), 0.0, 1.0), 5.0);

    // Sun glitter, only where the surface is in sunlight.
    let hv = normalize(v + g.to_sun.xyz);
    let nh = max(dot(n, hv), 0.0);
    var glint = pow(nh, 900.0) * 30.0 + pow(nh, 120.0) * 0.3;
    glint *= sun_vis;
    if glint > 0.001 {
        glint *= visible(in.world + vec3f(0.0, 0.05, 0.0), g.to_sun.xyz, 60.0, 0, 128);
    }
    var col = mix(below, refl, fres) + g.sun_color.rgb * glint;

    // Foam along edges where the water is shallow against something solid.
    let shore = smoothstep(0.5, 0.0, thick0);
    let foam = shore * smoothstep(0.35, 0.65, blotch + shore * 0.4) * 0.85;
    col = mix(col, vec3f(0.9) * light, foam);
    return vec4f(col, 1.0);
}
