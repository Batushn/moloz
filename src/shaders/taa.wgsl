// Temporal anti-aliasing: blends this frame with the reprojected history, clamped to what
// the current neighbourhood allows so moving things do not smear. Removes jagged edges and
// averages away the noise of soft shadows, glossy reflections and fog.

@group(1) @binding(0) var t_cur: texture_2d<f32>;
@group(1) @binding(1) var t_hist: texture_2d<f32>;
@group(1) @binding(2) var t_depth: texture_depth_2d;
@group(1) @binding(3) var t_motion: texture_2d<f32>; // from the G-buffer; > 50 = not written

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

fn to_ycocg(c: vec3f) -> vec3f {
    return vec3f(dot(c, vec3f(0.25, 0.5, 0.25)), dot(c, vec3f(0.5, 0.0, -0.5)), dot(c, vec3f(-0.25, 0.5, -0.25)));
}

fn from_ycocg(c: vec3f) -> vec3f {
    return vec3f(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

// Compress bright values so a single hot pixel cannot dominate the blend.
fn squash(c: vec3f) -> vec3f {
    return c / (1.0 + luma(c));
}

fn unsquash(c: vec3f) -> vec3f {
    return c / max(1.0 - luma(c), 1e-4);
}

fn hist(uv: vec2f) -> vec3f {
    return textureSampleLevel(t_hist, lin, uv, 0.0).rgb;
}

// Sharp history lookup (5-tap Catmull-Rom).
fn hist_sharp(uv: vec2f) -> vec3f {
    let size = g.screen.xy;
    let sp = uv * size;
    let tc = floor(sp - 0.5) + 0.5;
    let f = sp - tc;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let tc0 = (tc - 1.0) / size;
    let tc3 = (tc + 2.0) / size;
    let tc12 = (tc + w2 / w12) / size;
    var sum = hist(vec2f(tc12.x, tc0.y)) * w12.x * w0.y;
    sum += hist(vec2f(tc0.x, tc12.y)) * w0.x * w12.y;
    sum += hist(vec2f(tc12.x, tc12.y)) * w12.x * w12.y;
    sum += hist(vec2f(tc3.x, tc12.y)) * w3.x * w12.y;
    sum += hist(vec2f(tc12.x, tc3.y)) * w12.x * w3.y;
    let weight = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(sum / weight, vec3f(0.0));
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let px = vec2i(frag.xy);
    let size = vec2i(g.screen.xy);
    let cur4 = textureLoad(t_cur, px, 0);
    let cur = max(cur4.rgb, vec3f(0.0));
    if g.misc.x >= 0.999 {
        return vec4f(cur, cur4.a);
    }

    // Neighbourhood statistics, and the nearest surface around the pixel (reprojecting by
    // it keeps the edges of moving foreground things clean).
    var m1 = vec3f(0.0);
    var m2 = vec3f(0.0);
    var nearest = 1.0;
    var nearest_px = px;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(px + vec2i(x, y), vec2i(0), size - 1);
            let c = to_ycocg(squash(max(textureLoad(t_cur, q, 0).rgb, vec3f(0.0))));
            m1 += c;
            m2 += c * c;
            let d = textureLoad(t_depth, q, 0);
            if d < nearest {
                nearest = d;
                nearest_px = q;
            }
        }
    }
    let mean = m1 / 9.0;
    let sigma = sqrt(max(m2 / 9.0 - mean * mean, vec3f(0.0)));
    let lo = mean - sigma * 1.25;
    let hi = mean + sigma * 1.25;

    // Bodies wrote their own motion; elsewhere (sky, water) reproject by depth.
    var uv: vec2f;
    let mv = textureLoad(t_motion, nearest_px, 0).xy;
    if mv.x < 50.0 {
        uv = frag.xy * g.screen.zw - mv;
    } else {
        let npx = vec2f(nearest_px) + 0.5;
        let world = world_at(npx, nearest);
        let prev = g.prev_view_proj * vec4f(world, 1.0);
        if prev.w <= 0.0 {
            return vec4f(cur, cur4.a);
        }
        let prev_uv = vec2f(prev.x / prev.w * 0.5 + 0.5, 0.5 - prev.y / prev.w * 0.5);
        uv = (frag.xy + (prev_uv * g.screen.xy - npx)) * g.screen.zw;
    }
    if any(uv < vec2f(0.0)) || any(uv > vec2f(1.0)) {
        return vec4f(cur, cur4.a);
    }

    var h = to_ycocg(squash(hist_sharp(uv)));
    // Clip the history towards the neighbourhood mean until it fits the box.
    let center = (lo + hi) * 0.5;
    let extent = max((hi - lo) * 0.5, vec3f(1e-4));
    let offset = h - center;
    let ratio = abs(offset / extent);
    let m = max(ratio.x, max(ratio.y, ratio.z));
    if m > 1.0 {
        h = center + offset / m;
    }
    let blended = mix(h, to_ycocg(squash(cur)), g.misc.x);
    // Alpha carries the outline ink; it follows the colour's history.
    let ink = mix(textureSampleLevel(t_hist, lin, uv, 0.0).a, cur4.a, max(g.misc.x, 0.25));
    return vec4f(max(unsquash(from_ycocg(blended)), vec3f(0.0)), ink);
}
