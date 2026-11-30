// Global illumination probe update (compute). A grid of probes covers the occupancy grid;
// each one stores the light arriving from six directions (an ambient cube). Every frame a
// share of them traces rays through the occupancy grid: rays that escape see the sky (with
// the cheap clouds), rays that hit see that surface lit by the sun (with a traced shadow),
// by last frame's probes (so light bounces again and again) and by its own glow. The
// result is blended into what the probe had, so it converges over a few frames and
// follows destruction smoothly. lighting.wgsl reads the probes per pixel.

// The probes as rows of half floats, laid out like the texture (rows padded to 256 bytes);
// updated in place, then copied into the `probes` texture that everything samples.
@group(1) @binding(0) var<storage, read_write> buf: array<vec2u>;

fn slot(c: vec3i, f: i32) -> u32 {
    let size = vec3u(g.gi.xyz);
    let row = ((size.x * 8u + 255u) / 256u) * 256u / 8u;
    return (u32(c.z + f * i32(size.z)) * size.y + u32(c.y)) * row + u32(c.x);
}

fn load(c: vec3i, f: i32) -> vec4f {
    let v = buf[slot(c, f)];
    return vec4f(unpack2x16float(v.x), unpack2x16float(v.y));
}

fn store(c: vec3i, f: i32, v: vec4f) {
    buf[slot(c, f)] = vec2u(pack2x16float(v.xy), pack2x16float(v.zw));
}

// Face f of the ambient cube: +x, -x, +y, -y, +z, -z.
fn axis_dir(f: i32) -> vec3f {
    let s = select(1.0, -1.0, (f & 1) == 1);
    return select(select(vec3f(0.0, 0.0, s), vec3f(0.0, s, 0.0), f / 2 == 1), vec3f(s, 0.0, 0.0), f / 2 == 0);
}

fn solid(p: vec3f) -> bool {
    let c = (p - g.occ_origin.xyz) / g.occ_origin.w;
    if any(c < vec3f(0.0)) || any(c >= g.occ_dims.xyz) {
        return false;
    }
    return textureLoad(occ, vec3i(c), 0).r > 0.0;
}

// Random rotation, so successive updates sample different directions.
fn rotation(seed: vec3f) -> mat3x3f {
    let a = hash13(seed) * 6.2831853;
    let b = hash13(seed + 17.3) * 2.0 - 1.0;
    let c = hash13(seed + 41.9) * 6.2831853;
    let axis = vec3f(sqrt(1.0 - b * b) * cos(c), b, sqrt(1.0 - b * b) * sin(c));
    let s = sin(a);
    let k = cos(a);
    let t = 1.0 - k;
    let x = axis.x;
    let y = axis.y;
    let z = axis.z;
    return mat3x3f(
        vec3f(t * x * x + k, t * x * y + s * z, t * x * z - s * y),
        vec3f(t * x * y - s * z, t * y * y + k, t * y * z + s * x),
        vec3f(t * x * z + s * y, t * y * z - s * x, t * z * z + k),
    );
}

// One thread per probe traced this frame: every `period`-th probe, starting at a phase
// that moves on each frame (or all of them while warming up).
@compute @workgroup_size(64)
fn update(@builtin(global_invocation_id) gid: vec3u) {
    let size = vec3u(g.gi.xyz);
    let total = size.x * size.y * size.z;
    let everything = g.gi_update.w > 0.5;
    let period = select(max(u32(g.gi_update.y), 1u), 1u, everything);
    let index = gid.x * period + u32(g.frame.z) % period;
    if index >= total {
        return;
    }
    let c = vec3i(vec3u(index % size.x, (index / size.x) % size.y, index / (size.x * size.y)));
    var prev: array<vec4f, 6>;
    for (var f = 0; f < 6; f++) {
        prev[f] = load(c, f);
    }

    // Find a spot in the open near the probe's grid position.
    let spacing = g.gi_grid.w;
    let centre = g.gi_grid.xyz + vec3f(c) * spacing;
    var o = centre;
    var ok = !solid(o);
    if !ok {
        for (var f = 0; f < 6; f++) {
            let q = centre + axis_dir(f) * spacing * 0.33;
            if !solid(q) {
                o = q;
                ok = true;
                break;
            }
        }
    }
    if !ok {
        for (var f = 0; f < 6; f++) {
            store(c, f, vec4f(0.0));
        }
        return;
    }

    // Probes with nothing solid within about a probe spacing light no surface; they only
    // feed fog, so a few rays do.
    let lvl = clamp(i32(round(log2(spacing / g.occ_origin.w))), 0, i32(g.occ_dims.w) - 1);
    let cell = vec3i(floor((centre - g.occ_origin.xyz) / g.occ_origin.w)) >> vec3u(u32(lvl));
    let top = vec3i(g.occ_dims.xyz) >> vec3u(u32(lvl));
    var near = false;
    for (var k = 0; k < 27; k++) {
        let q = cell + vec3i(k % 3 - 1, (k / 3) % 3 - 1, k / 9 - 1);
        if all(q >= vec3i(0)) && all(q < top) && textureLoad(occ, q, lvl).r > 0.0 {
            near = true;
            break;
        }
    }
    let rays = select(max(i32(g.gi_update.x) / 4, 3), i32(g.gi_update.x), near);
    let rot = rotation(vec3f(c) + vec3f(g.frame.z * 0.618, 0.0, 0.0));
    var sum: array<vec3f, 6>;
    var wsum: array<f32, 6>;
    for (var f = 0; f < 6; f++) {
        sum[f] = vec3f(0.0);
        wsum[f] = 0.0;
    }
    let vs = g.occ_origin.w;
    let count = u32(g.misc.y);
    for (var r = 0; r < rays; r++) {
        // Spherical Fibonacci directions, randomly rotated.
        let z = 1.0 - (f32(r) + 0.5) / f32(rays) * 2.0;
        let phi = f32(r) * 2.3999632;
        let rr = sqrt(max(1.0 - z * z, 0.0));
        let dir = rot * vec3f(rr * cos(phi), z, rr * sin(phi));
        let h = trace(o, dir, 64.0, 96, 1);
        var radiance: vec3f;
        if h.t < 0.0 {
            let cl = clouds_flat(dir);
            radiance = (sky_dome(dir) * cl.a + cl.rgb) * g.sky_zenith.w;
        } else {
            let hp = o + dir * h.t + h.n * vs * 0.5;
            radiance = shade_hit(hp, h.n, h.mat, true, 1);
            // Bounce strength, but never the glow (that is the material's own light).
            let props = textureLoad(palette, vec2i(i32(h.mat), 1), 0);
            let alb = textureLoad(palette, vec2i(i32(h.mat), 0), 0).rgb;
            let glow = alb * props.z;
            radiance = (radiance - glow) * g.gi.w + glow;
            // Lamps light what the ray hit (no shadows: this is already the second bounce).
            var lit = vec3f(0.0);
            for (var i = 0u; i < count; i++) {
                let li = light_at(i, hp);
                if li.w > 0.0 {
                    lit += li.rgb * max(dot(h.n, (lights[i].pos_range.xyz - hp) / li.w), 0.0);
                }
            }
            radiance += alb * (1.0 - props.y) * lit * g.gi.w;
        }
        for (var f = 0; f < 6; f++) {
            let w = max(dot(dir, axis_dir(f)), 0.0);
            sum[f] += radiance * w;
            wsum[f] += w;
        }
    }
    let alpha = g.gi_update.z;
    for (var f = 0; f < 6; f++) {
        let fresh = sum[f] / max(wsum[f], 1e-4);
        var v = fresh;
        if prev[f].a > 0.5 {
            v = mix(prev[f].rgb, fresh, alpha);
        }
        store(c, f, vec4f(v, 1.0));
    }
}
