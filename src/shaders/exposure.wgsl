// Auto exposure: measures the average brightness from the smallest bloom level and moves
// the exposure towards it a little each frame, like an eye adapting. Output: one texel.

@group(1) @binding(0) var t_small: texture_2d<f32>;
@group(1) @binding(1) var t_prev: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

@fragment
fn fs() -> @location(0) vec4f {
    let dims = vec2i(textureDimensions(t_small));
    var sum = 0.0;
    var weight = 0.0;
    for (var y = 0; y < min(dims.y, 48); y++) {
        for (var x = 0; x < min(dims.x, 64); x++) {
            let uv = (vec2f(f32(x), f32(y)) + 0.5) / vec2f(dims);
            // The middle of the screen counts more than the edges.
            let w = 1.0 - smoothstep(0.2, 0.75, length(uv - 0.5));
            sum += log2(max(luma(textureLoad(t_small, vec2i(x, y), 0).rgb), 1e-4)) * (w + 0.1);
            weight += w + 0.1;
        }
    }
    let average = exp2(sum / weight);
    let target_exposure = clamp(0.20 / average, 0.08, 6.0);
    var prev = textureLoad(t_prev, vec2i(0), 0).r;
    if g.misc.z > 0.5 || prev <= 0.0 || prev != prev {
        prev = target_exposure;
    }
    // Eyes adjust to brightness faster than to darkness.
    let speed = select(1.1, 3.0, target_exposure < prev);
    let e = prev + (target_exposure - prev) * (1.0 - exp(-g.frame.w * speed));
    return vec4f(e, 0.0, 0.0, 1.0);
}
