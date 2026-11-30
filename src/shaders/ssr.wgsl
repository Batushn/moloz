// Screen-space reflections, shared by reflect.wgsl and water.wgsl. The including shader
// must declare `t_color` (a filterable colour image of the scene) and `t_dist` (distance
// along each pixel's view ray, 0 = sky).

// Marches from `p` along `r` over the screen. rgb = colour found, a = confidence (0 = miss).
fn ssr(p: vec3f, r: vec3f, px: vec2f) -> vec4f {
    let dims = g.screen.xy;
    let cam = g.cam_pos.xyz;
    var step_len = 0.06 + 0.012 * length(p - cam);
    var t = step_len * (0.3 + ign(px));
    var prev_t = 0.0;
    for (var i = 0; i < 36; i++) {
        let q = p + r * t;
        let s = to_screen(q);
        if s.z == 0.0 || any(s.xy < vec2f(0.0)) || any(s.xy > vec2f(1.0)) {
            return vec4f(0.0);
        }
        let scene = textureLoad(t_dist, vec2i(s.xy * dims), 0).r;
        let ray_d = length(q - cam);
        if scene > 0.0 && ray_d > scene {
            if ray_d - scene > max(step_len * 2.5, 0.3) {
                return vec4f(0.0); // went behind something thick: the reflection is hidden
            }
            // Binary search for the exact crossing.
            var lo = prev_t;
            var hi = t;
            for (var j = 0; j < 5; j++) {
                let mid = (lo + hi) * 0.5;
                let qm = p + r * mid;
                let sm = to_screen(qm);
                let dm = textureLoad(t_dist, vec2i(clamp(sm.xy, vec2f(0.0), vec2f(0.9999)) * dims), 0).r;
                if dm > 0.0 && length(qm - cam) > dm {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            let uv = to_screen(p + r * hi).xy;
            let edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
            let fade = smoothstep(0.0, 0.08, edge) * (1.0 - f32(i) / 36.0);
            return vec4f(textureSampleLevel(t_color, lin, uv, 0.0).rgb, fade);
        }
        prev_t = t;
        t += step_len;
        step_len *= 1.14;
    }
    return vec4f(0.0);
}

// What the sky and surroundings look like in direction `r` from `p`, without screen data.
// Rough surfaces get a blurred sky; reflections that run into walls get dim indoor light.
fn env_fallback(p: vec3f, n: vec3f, r: vec3f, rough: f32) -> vec3f {
    let blurred = sky_irradiance(r) / max(g.sky_zenith.w, 1e-3);
    var c = mix(sky_base(r), blurred, smoothstep(0.0, 0.7, rough));
    if rough < 0.6 {
        let open = visible(p + n * g.occ_origin.w * 1.5, r, 24.0, 0, 96);
        let indoor = sky_irradiance(vec3f(0.0, 0.3, 0.0)) * 0.3;
        c = mix(indoor, c, open);
    }
    return c;
}
