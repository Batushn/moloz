// Generates the tiling 3D noise the clouds are made of (compute, once at start-up).
// r = Perlin-Worley (billowy shapes), g, b, a = Worley noise at 3 rising frequencies
// (erosion detail). Everything wraps at the texture edge. Not prepended with common.wgsl.

@group(0) @binding(0) var out_noise: texture_storage_3d<rgba8unorm, write>;

fn hash33(p: vec3i) -> vec3f {
    var q = vec3u(p) * vec3u(1597334673u, 3812015801u, 2798796415u);
    q = (q.x ^ q.y ^ q.z) * vec3u(1597334673u, 3812015801u, 2798796415u);
    return vec3f(q) / 4294967295.0;
}

fn wrapi(c: vec3i, period: i32) -> vec3i {
    return ((c % period) + period) % period;
}

// Tiling gradient noise, -1..1 roughly.
fn perlin(p: vec3f, period: i32) -> f32 {
    let i = vec3i(floor(p));
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    var n = array<f32, 8>();
    for (var k = 0; k < 8; k++) {
        let o = vec3i(k & 1, (k >> 1) & 1, (k >> 2) & 1);
        let grad = normalize(hash33(wrapi(i + o, period)) * 2.0 - 1.0);
        n[k] = dot(grad, f - vec3f(o));
    }
    let x0 = mix(n[0], n[1], u.x);
    let x1 = mix(n[2], n[3], u.x);
    let x2 = mix(n[4], n[5], u.x);
    let x3 = mix(n[6], n[7], u.x);
    return mix(mix(x0, x1, u.y), mix(x2, x3, u.y), u.z);
}

// Tiling Worley noise: 1 near feature points, 0 far from them.
fn worley(p: vec3f, period: i32) -> f32 {
    let i = vec3i(floor(p));
    let f = fract(p);
    var d = 1e9;
    for (var k = 0; k < 27; k++) {
        let o = vec3i(k % 3 - 1, (k / 3) % 3 - 1, k / 9 - 1);
        let feature = vec3f(o) + hash33(wrapi(i + o, period));
        let v = feature - f;
        d = min(d, dot(v, v));
    }
    return 1.0 - clamp(sqrt(d), 0.0, 1.0);
}

fn worley_fbm(p: vec3f, freq: i32) -> f32 {
    return worley(p * f32(freq), freq) * 0.625 + worley(p * f32(freq * 2), freq * 2) * 0.25 + worley(p * f32(freq * 4), freq * 4) * 0.125;
}

@compute @workgroup_size(4, 4, 4)
fn generate(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(out_noise);
    if any(id >= size) {
        return;
    }
    let p = (vec3f(id) + 0.5) / vec3f(size);
    var pn = 0.0;
    var amp = 1.0;
    var freq = 4;
    for (var o = 0; o < 4; o++) {
        pn += perlin(p * f32(freq), freq) * amp;
        amp *= 0.5;
        freq *= 2;
    }
    pn = clamp(pn * 0.6 + 0.5, 0.0, 1.0);
    let w = worley_fbm(p, 4);
    // Perlin-Worley: Perlin's soft shapes with Worley's billows.
    let pw = clamp((pn - (w - 1.0)) / (1.0 - (w - 1.0)), 0.0, 1.0);
    textureStore(out_noise, vec3i(id), vec4f(pw, worley_fbm(p, 4), worley_fbm(p, 8), worley_fbm(p, 16)));
}
