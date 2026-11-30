// Composite: ink outlines, distance haze, the murk of being under water, and volumetric fog
// laid over the lit scene. Still HDR; TAA comes next.

@group(1) @binding(0) var t_scene: texture_2d<f32>;
@group(1) @binding(1) var t_vol: texture_2d<f32>;
@group(1) @binding(2) var t_depth: texture_depth_2d;
@group(1) @binding(3) var t_normal: texture_2d<f32>;
@group(1) @binding(4) var t_dist: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

fn depth_at(px: vec2i) -> f32 {
    let q = clamp(px, vec2i(0), vec2i(g.screen.xy) - 1);
    let d = textureLoad(t_dist, q, 0).r;
    return select(d, 1e4, d <= 0.0);
}

// How strongly `px` is separated from its neighbour `q` by a silhouette, a crease or a
// border between bodies. Only the nearer pixel gets inked, so lines stay one pixel wide.
fn edge_to(px: vec2i, q_in: vec2i) -> f32 {
    let q = clamp(q_in, vec2i(0), vec2i(g.screen.xy) - 1);
    let d0 = depth_at(px);
    let d1 = depth_at(q);
    let n0 = textureLoad(t_normal, px, 0);
    let n1 = textureLoad(t_normal, q, 0);
    let silhouette = smoothstep(0.03, 0.08, (d1 - d0) / d0);
    let is_surface = step(0.5, dot(n1.xyz, n1.xyz));
    let crease = smoothstep(0.3, 0.7, 1.0 - dot(n0.xyz, n1.xyz)) * step(d0, d1 + 0.02) * is_surface;
    let border = step(0.001, abs(n0.w - n1.w)) * step(d0, d1) * is_surface * 0.6;
    return max(silhouette, max(crease, border));
}

fn edge_at(px: vec2i) -> f32 {
    if depth_at(px) > 9e3 {
        return 0.0;
    }
    let e = max(
        max(edge_to(px, px + vec2i(1, 0)), edge_to(px, px - vec2i(1, 0))),
        max(edge_to(px, px + vec2i(0, 1)), edge_to(px, px - vec2i(0, 1))),
    );
    // Thin the lines out in the distance so far-away detail does not turn into ink.
    return e * clamp(1.5 - depth_at(px) / 60.0, 0.25, 1.0);
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let px = vec2i(frag.xy);
    var color = textureLoad(t_scene, px, 0).rgb;
    let depth = textureLoad(t_depth, px, 0);
    let is_sky = depth >= 1.0;
    let debug = i32(g.shadow_tint.w + 0.5);
    if debug == 1 || debug == 5 {
        return vec4f(color, 0.0);
    } else if debug == 2 {
        return vec4f(textureLoad(t_normal, px, 0).xyz * 0.5 + 0.5, 0.0);
    } else if debug == 3 {
        return vec4f(textureSampleLevel(t_vol, lin, frag.xy * g.screen.zw, 0.0).rgb, 0.0);
    } else if debug == 4 {
        let gd = textureLoad(t_dist, px, 0).r;
        return vec4f(vec3f(fract(gd / 10.0)), 0.0);
    }
    let rd = pixel_ray(frag.xy);
    var d = 1e4;
    if !is_sky {
        d = length(world_at(frag.xy, depth) - g.cam_pos.xyz);
    }

    // Ink outlines are worked out here (the G-buffer is at hand) but applied after tone
    // mapping in post.wgsl, so they stay dark on bright surfaces. TAA carries them in alpha.
    var ink = 0.0;
    if g.style_a.x > 0.0 {
        // Skip pixels where water covers the G-buffer.
        let gd = textureLoad(t_dist, px, 0).r;
        if gd > 0.0 && abs(gd - d) < 0.05 * d + 0.05 {
            ink = edge_at(px) * g.style_a.x * (1.0 - g.style_c.y * 0.5);
        }
    }

    if g.water_shallow.w > 0.5 {
        let absorb = exp(-d / g.water.y * vec3f(1.6, 0.85, 0.6));
        let light = g.sun_color.rgb * max(g.to_sun.y, 0.0) * 0.25 + sky_irradiance(vec3f(0.0, 1.0, 0.0));
        color = color * absorb + g.water_deep.rgb * light * (1.0 - absorb);
    } else if !is_sky {
        let haze = 1.0 - exp(-d * g.sky_horizon.w);
        // Haze takes the sky's colour but never the sun disc: the disc would show through walls.
        let dir = normalize(vec3f(rd.x, max(rd.y, 0.02), rd.z));
        color = mix(color, sky_base(dir), haze);
    }

    if g.fog_color.w > 0.5 {
        // Eight bilinear taps on a disc blur away the fog's dither; taps that land on
        // something much nearer or further count less, so fog does not bleed over edges.
        let uv = frag.xy * g.screen.zw;
        let d0 = depth_at(px);
        var fog = textureSampleLevel(t_vol, lin, uv, 0.0);
        var wsum = 1.0;
        for (var i = 0; i < 8; i++) {
            let a = f32(i) * 0.785398 + 0.39;
            let off = vec2f(cos(a), sin(a)) * select(1.5, 3.0, (i & 1) == 1);
            let q = frag.xy + off;
            let dq = depth_at(vec2i(q));
            let w = 1.0 / (1.0 + abs(dq - d0) / (0.04 * d0 + 0.05));
            fog += textureSampleLevel(t_vol, lin, q * g.screen.zw, 0.0) * w;
            wsum += w;
        }
        fog /= wsum;
        color = color * fog.a + fog.rgb;
        ink *= fog.a;
    }
    return vec4f(color, ink);
}
