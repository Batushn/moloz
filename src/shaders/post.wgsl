// Final pass: lens and film effects, exposure, tone mapping, colour grading and the
// art-style knobs from `Style`. Reads the anti-aliased HDR image.

@group(1) @binding(0) var t_hdr: texture_2d<f32>;
@group(1) @binding(1) var t_bloom: texture_2d<f32>;
@group(1) @binding(2) var t_bloom_low: texture_2d<f32>;
@group(1) @binding(3) var t_ana: texture_2d<f32>;
@group(1) @binding(4) var t_exposure: texture_2d<f32>;
@group(1) @binding(5) var t_precip: texture_2d<f32>; // rain and snow, premultiplied
@group(1) @binding(6) var t_dist: texture_2d<f32>;   // distance along each pixel's ray (0 = sky)

// Distance at a render pixel (sky = very far).
fn dist_at(px: vec2f) -> f32 {
    let d = textureLoad(t_dist, clamp(vec2i(px), vec2i(0), vec2i(g.screen.xy) - 1), 0).r;
    return select(d, 1e4, d <= 0.0);
}

// Blur radius in render pixels for something `d` metres away: strong in front of the
// focus, gentler behind it, capped.
fn coc(d: f32, focus: f32) -> f32 {
    let k = 1.0 - focus / max(d, 0.05);
    let px = select(-k * 0.06, k * 0.012, k > 0.0) * g.lens.x * g.screen.y;
    return min(px, 0.03 * g.screen.y);
}

// Depth of field by gathering: taps nearer than the pixel spill over it when their own
// blur reaches it; taps further away count only within the pixel's own blur.
fn depth_of_field(ip: vec2f, sharp: vec3f) -> vec3f {
    var focus = g.lens.y;
    if focus <= 0.0 {
        focus = dist_at(g.screen.xy * 0.5);
    }
    let d0 = dist_at(ip);
    let c0 = coc(d0, focus);
    // How far blurred foreground nearby could spill onto this pixel.
    let reach = 0.03 * g.screen.y;
    var spill = 0.0;
    for (var i = 0; i < 8; i++) {
        let a = f32(i) * 0.785398;
        let q = ip + vec2f(cos(a), sin(a)) * reach * 0.6;
        let dq = dist_at(q);
        if dq < d0 {
            spill = max(spill, coc(dq, focus));
        }
    }
    let radius = max(c0, spill * 0.8);
    if radius < 0.75 {
        return sharp;
    }
    var sum = sharp;
    var wsum = 1.0;
    let rot = hash13(vec3f(ip, g.frame.z % 7.0)) * 6.2831853;
    for (var i = 0; i < 24; i++) {
        let r = sqrt((f32(i) + 0.5) / 24.0) * radius;
        let a = f32(i) * 2.3999632 + rot;
        let q = ip + vec2f(cos(a), sin(a)) * r;
        let dq = dist_at(q);
        let cq = coc(dq, focus);
        var w: f32;
        if dq < d0 - 0.05 * d0 {
            w = smoothstep(r - 1.0, r + 0.5, cq);
        } else {
            w = smoothstep(r - 1.0, r + 0.5, min(c0, cq + c0 * 0.5));
        }
        sum += textureSampleLevel(t_hdr, lin, q * g.screen.zw, 0.0).rgb * w;
        wsum += w;
    }
    return sum / wsum;
}

const BLOOM_LEVELS = 6.0;
const ANA_LEVELS = 5.0;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

fn aces(x: vec3f) -> vec3f {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3f(0.0), vec3f(1.0));
}

fn agx_curve(x: vec3f) -> vec3f {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}

fn agx(c: vec3f) -> vec3f {
    let inset = mat3x3f(
        vec3f(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3f(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3f(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let outset = mat3x3f(
        vec3f(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3f(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3f(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    var v = inset * c;
    v = clamp(log2(max(v, vec3f(1e-10))), vec3f(min_ev), vec3f(max_ev));
    v = (v - min_ev) / (max_ev - min_ev);
    v = agx_curve(v);
    v = outset * v;
    return pow(clamp(v, vec3f(0.0), vec3f(1.0)), vec3f(2.2));
}

// The anti-aliased image at a position in its own pixels (bilinear, so it also upscales
// when `render_scale` < 1).
fn hdr(px: vec2f) -> vec3f {
    if g.precip.w > 0.5 {
        // Pixel art: hard pixel edges when blowing the image up.
        return textureLoad(t_hdr, clamp(vec2i(floor(px)), vec2i(0), vec2i(g.screen.xy) - 1), 0).rgb;
    }
    return textureSampleLevel(t_hdr, lin, px * g.screen.zw, 0.0).rgb;
}

// 16 taps on a spiral around a pixel.
fn disc_blur(center: vec2f, radius: f32, rot: f32) -> vec3f {
    var sum = vec3f(0.0);
    for (var i = 0; i < 16; i++) {
        let r = sqrt((f32(i) + 0.5) / 16.0) * radius;
        let a = f32(i) * 2.3999632 + rot;
        sum += hdr(center + vec2f(cos(a), sin(a)) * r);
    }
    return sum / 16.0;
}

// Ghost images of bright lights mirrored through the centre, plus a faint halo ring.
fn lens_flare(uv: vec2f, exposure: f32) -> vec3f {
    // Only lights far brighter than what the exposure shows make ghosts.
    let threshold = 6.0 / max(exposure, 1e-3);
    let flip = vec2f(1.0) - uv;
    let ghost_step = (vec2f(0.5) - flip) * 0.42;
    var sum = vec3f(0.0);
    for (var i = 0; i < 5; i++) {
        let p = fract(flip + ghost_step * f32(i));
        let w = pow(1.0 - clamp(length(vec2f(0.5) - p) / 0.7071, 0.0, 1.0), 8.0);
        let tint = vec3f(0.5 + 0.4 * sin(f32(i) * 1.7), 0.55 + 0.35 * sin(f32(i) * 2.3 + 1.0), 0.9) * 0.45;
        sum += max(textureSampleLevel(t_bloom_low, lin, p, 0.0).rgb - vec3f(threshold), vec3f(0.0)) * w * tint;
    }
    let to_center = vec2f(0.5) - flip;
    // Weighted by how close the *sampled* point is to the centre, so a light near the centre
    // makes a ring at 0.45. (Weighting by the ring itself pulled bright sky into a fan of
    // streaks converging on the crosshair.)
    let halo_p = flip + normalize(to_center + vec2f(1e-5)) * 0.45;
    let hw = pow(1.0 - clamp(length(vec2f(0.5) - halo_p) / 0.7071, 0.0, 1.0), 5.0);
    sum += max(textureSampleLevel(t_bloom_low, lin, halo_p, 0.0).rgb - vec3f(threshold), vec3f(0.0)) * hw * vec3f(0.7, 0.8, 1.0);
    return sum;
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let uv = frag.xy * g.output.zw;
    let ip = uv * g.screen.xy; // the same spot in the (possibly smaller) render
    let rot = hash13(vec3f(frag.xy, 3.0)) * 6.2831853;

    // Chromatic aberration: red and blue land slightly apart towards the edges.
    var color: vec3f;
    let ca = g.style_d.z;
    if ca > 0.0 {
        let off = (uv - 0.5) * ca * 0.012 * length(uv - 0.5) * g.screen.xy;
        color = vec3f(hdr(ip - off).r, hdr(ip).g, hdr(ip + off).b);
    } else {
        color = hdr(ip);
    }

    if g.lens.x > 0.0 {
        color = depth_of_field(ip, color);
    }

    // Tilt shift: the further from the horizontal focus band, the blurrier.
    let blur = smoothstep(0.24, 0.5, abs(uv.y - 0.5)) * g.style_c.y;
    if blur > 0.02 {
        color = disc_blur(ip, blur * 0.011 * g.screen.y, rot);
    } else if g.style_d.w > 0.0 {
        // Sharpen against the four neighbours, never past their range (no halos).
        let a = hdr(ip + vec2f(1.0, 0.0));
        let b = hdr(ip - vec2f(1.0, 0.0));
        let c = hdr(ip + vec2f(0.0, 1.0));
        let d = hdr(ip - vec2f(0.0, 1.0));
        let lo = min(min(a, b), min(min(c, d), color));
        let hi = max(max(a, b), max(max(c, d), color));
        color = clamp(color + (color - (a + b + c + d) * 0.25) * g.style_d.w * 1.5, lo, hi);
    }

    if g.precip.x + g.precip.y > 0.0 {
        var pr = textureSampleLevel(t_precip, lin, uv, 0.0);
        if g.precip.w > 0.5 {
            pr = textureLoad(t_precip, clamp(vec2i(floor(ip)), vec2i(0), vec2i(g.screen.xy) - 1), 0);
        }
        color = color * (1.0 - pr.a) + pr.rgb;
    }

    // Natural lens vignetting (cos⁴ of the angle off the axis), before the film response
    // like in a camera, so it scales with the field of view.
    if g.style_a.w > 0.0 {
        let tan_half = g.outline_color.w * g.screen.y * 0.5;
        let q = (uv - 0.5) * 2.0 * vec2f(g.output.x * g.output.w, 1.0) * tan_half;
        let c2 = 1.0 / (1.0 + dot(q, q));
        color *= pow(c2 * c2, g.style_a.w * 0.55);
    }

    let bloom = textureSampleLevel(t_bloom, lin, uv, 0.0).rgb / BLOOM_LEVELS;
    color = mix(color, bloom, clamp(g.style_c.z * 0.12, 0.0, 1.0));
    if g.style_d.x > 0.0 {
        color += textureSampleLevel(t_ana, lin, uv, 0.0).rgb / ANA_LEVELS * g.anamorphic_color.rgb * g.style_d.x;
    }
    let auto_e = textureLoad(t_exposure, vec2i(0), 0).r;
    let exposure = g.style_b.z * mix(1.0, auto_e, g.style_e.x);
    if g.style_d.y > 0.0 {
        color += lens_flare(uv, exposure) * g.style_d.y * 0.08;
    }
    color *= exposure;

    if g.style_e.y > 0.5 {
        color = agx(color);
    } else {
        color = aces(color);
    }

    // Ink outlines (worked out in composite.wgsl), multiplying the tone-mapped colour.
    let ink = textureSampleLevel(t_hdr, lin, uv, 0.0).a;
    if ink > 0.0 {
        color *= mix(vec3f(1.0), g.outline_color.rgb, clamp(ink * 1.5, 0.0, 1.0));
    }

    // Contrast around middle grey, then saturation.
    color = 0.18 * pow(max(color, vec3f(0.0)) / 0.18, vec3f(g.style_b.w));
    let l = luma(color);
    color = max(mix(vec3f(l), color, g.style_a.z), vec3f(0.0));

    if g.style_a.y >= 2.0 {
        // Quantise in display space so the steps look even.
        let levels = g.style_a.y;
        let disp = pow(color, vec3f(1.0 / 2.2));
        color = pow(floor(disp * levels + 0.5) / levels, vec3f(2.2));
    }


    // Film grain: strongest in the mid-tones, different every frame.
    if g.style_c.w > 0.0 {
        // In pixel-art mode the grain is per art pixel, not per screen pixel.
        let gp = select(frag.xy, floor(ip), g.precip.w > 0.5);
        let n = hash13(vec3f(gp, g.frame.z % 97.0)) + hash13(vec3f(gp + 31.0, g.frame.z % 89.0)) - 1.0;
        let mid = 1.0 - abs(luma(color) * 2.0 - 1.0);
        color *= 1.0 + n * 0.1 * g.style_c.w * (0.4 + mid);
    }

    // Crosshair: a light dot with a dark ring so it reads on any background.
    let ch = g.style_e.w;
    if ch > 0.0 {
        let d = length(frag.xy - g.output.xy * 0.5);
        color = mix(color, vec3f(0.05), smoothstep(ch + 2.0, ch + 1.0, d) * 0.8);
        color = mix(color, vec3f(1.0), smoothstep(ch + 0.5, ch - 0.5, d));
    }

    // Cinema bars.
    if g.lens.z > 0.0 {
        let bar = max(0.0, (g.output.y - g.output.x / g.lens.z) * 0.5);
        if frag.y < bar || frag.y > g.output.y - bar {
            return vec4f(0.0, 0.0, 0.0, 1.0);
        }
    }

    // A little dither hides banding in the sky.
    color += (hash13(vec3f(frag.xy, g.frame.z % 61.0)) - 0.5) / 255.0;
    return vec4f(color, 1.0);
}
