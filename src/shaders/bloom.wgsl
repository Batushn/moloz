// Bloom and anamorphic streaks. Bloom: a chain of half-size copies (13-tap filter, with a
// firefly-proof first step), then added back up level by level with a tent filter.
// Anamorphic: the bright parts squeezed into a short, wide image and blurred only
// sideways, which gives long horizontal streaks.
// The destination size is derived from the source: half (down), double (up), as render.rs makes them.

@group(1) @binding(0) var src: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

fn s(uv: vec2f) -> vec3f {
    return textureSampleLevel(src, lin, uv, 0.0).rgb;
}

fn src_size() -> vec2f {
    return vec2f(textureDimensions(src));
}

fn karis(c: vec3f) -> f32 {
    return 1.0 / (1.0 + luma(c));
}

fn down13(uv: vec2f, first: bool) -> vec3f {
    let t = 1.0 / src_size();
    let a = s(uv + t * vec2f(-2.0, -2.0));
    let b = s(uv + t * vec2f(0.0, -2.0));
    let c = s(uv + t * vec2f(2.0, -2.0));
    let d = s(uv + t * vec2f(-2.0, 0.0));
    let e = s(uv);
    let f = s(uv + t * vec2f(2.0, 0.0));
    let gg = s(uv + t * vec2f(-2.0, 2.0));
    let h = s(uv + t * vec2f(0.0, 2.0));
    let i = s(uv + t * vec2f(2.0, 2.0));
    let j = s(uv + t * vec2f(-1.0, -1.0));
    let k = s(uv + t * vec2f(1.0, -1.0));
    let l = s(uv + t * vec2f(-1.0, 1.0));
    let m = s(uv + t * vec2f(1.0, 1.0));
    if first {
        // Weight each group by its brightness so lone hot pixels do not flicker.
        let g0 = (j + k + l + m) * 0.25;
        let g1 = (a + b + d + e) * 0.25;
        let g2 = (b + c + e + f) * 0.25;
        let g3 = (d + e + gg + h) * 0.25;
        let g4 = (e + f + h + i) * 0.25;
        let w0 = karis(g0) * 0.5;
        let w1 = karis(g1) * 0.125;
        let w2 = karis(g2) * 0.125;
        let w3 = karis(g3) * 0.125;
        let w4 = karis(g4) * 0.125;
        let sum = g0 * w0 + g1 * w1 + g2 * w2 + g3 * w3 + g4 * w4;
        return min(sum / (w0 + w1 + w2 + w3 + w4), vec3f(256.0));
    }
    return e * 0.125 + (a + c + gg + i) * 0.03125 + (b + d + f + h) * 0.0625 + (j + k + l + m) * 0.125;
}

@fragment
fn down_first(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    return vec4f(down13(frag.xy / floor(src_size() * 0.5), true), 1.0);
}

@fragment
fn down(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    return vec4f(down13(frag.xy / max(floor(src_size() * 0.5), vec2f(1.0)), false), 1.0);
}

// Additive blending puts this on top of the larger level.
@fragment
fn up(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let uv = frag.xy / (src_size() * 2.0);
    let t = 1.0 / src_size();
    var c = s(uv) * 4.0;
    c += (s(uv + vec2f(t.x, 0.0)) + s(uv - vec2f(t.x, 0.0)) + s(uv + vec2f(0.0, t.y)) + s(uv - vec2f(0.0, t.y))) * 2.0;
    c += s(uv + t) + s(uv - t) + s(uv + vec2f(t.x, -t.y)) + s(uv + vec2f(-t.x, t.y));
    return vec4f(c / 16.0, 1.0);
}

// From the half-size bloom level into an image half as tall: keep only very bright parts.
@fragment
fn ana_first(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let uv = frag.xy / vec2f(src_size().x, floor(src_size().y * 0.5));
    let c = s(uv);
    let bright = max(c - vec3f(1.5), vec3f(0.0));
    return vec4f(min(bright, vec3f(64.0)), 1.0);
}

@fragment
fn ana_down(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let uv = frag.xy / vec2f(max(floor(src_size().x * 0.5), 1.0), src_size().y);
    let t = 1.0 / src_size().x;
    let c = s(uv + vec2f(-1.5 * t, 0.0)) + s(uv + vec2f(-0.5 * t, 0.0)) + s(uv + vec2f(0.5 * t, 0.0)) + s(uv + vec2f(1.5 * t, 0.0));
    return vec4f(c * 0.25, 1.0);
}

@fragment
fn ana_up(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let uv = frag.xy / vec2f(src_size().x * 2.0, src_size().y);
    let t = 1.0 / src_size().x;
    let c = s(uv - vec2f(t, 0.0)) * 0.25 + s(uv) * 0.5 + s(uv + vec2f(t, 0.0)) * 0.25;
    return vec4f(c, 1.0);
}
