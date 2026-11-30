// Reflections: adds what each shiny pixel reflects, found on screen (SSR) or, failing that,
// traced through the occupancy grid (`env_fallback`). Prepended with ssr.wgsl.

@group(1) @binding(0) var t_color: texture_2d<f32>; // lit scene from lighting.wgsl
@group(1) @binding(1) var t_dist: texture_2d<f32>;
@group(1) @binding(2) var t_spec: texture_2d<f32>;
@group(1) @binding(3) var t_normal: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

// A direction inside the GGX reflection lobe, picked by two random numbers.
fn sample_ggx(n: vec3f, rough: f32, u: vec2f) -> vec3f {
    let a = rough * rough;
    let phi = 6.2831853 * u.x;
    let cos_t = sqrt((1.0 - u.y) / (1.0 + (a * a - 1.0) * u.y));
    let sin_t = sqrt(1.0 - cos_t * cos_t);
    let up = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(n.z) > 0.9);
    let tx = normalize(cross(up, n));
    let ty = cross(n, tx);
    return normalize(tx * cos(phi) * sin_t + ty * sin(phi) * sin_t + n * cos_t);
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> @location(0) vec4f {
    let px = vec2i(frag.xy);
    let lit = textureLoad(t_color, px, 0).rgb;
    let spec = textureLoad(t_spec, px, 0);
    if max(spec.r, max(spec.g, spec.b)) < 0.003 {
        return vec4f(lit, 1.0);
    }
    let rd = pixel_ray(frag.xy);
    let t = textureLoad(t_dist, px, 0).r;
    let n = textureLoad(t_normal, px, 0).xyz;
    let p = g.cam_pos.xyz + rd * t;
    let rough = spec.a;

    var r = reflect(rd, n);
    if rough > 0.04 {
        // Each frame picks another direction inside the blurry lobe; TAA averages them.
        let u = vec2f(ign(frag.xy), ign(frag.xy + 17.0));
        // A narrower lobe than the true one: a little less blur, far less noise.
        let h = sample_ggx(n, rough * 0.7, u);
        let rr = reflect(rd, h);
        if dot(rr, n) > 0.0 {
            r = rr;
        }
    }
    // Screen-space first; trace (or fall back to the sky) only where that found nothing.
    var hit = vec4f(0.0);
    if g.style_e.z > 0.5 && rough < 0.55 {
        hit = ssr(p + n * 0.02, r, frag.xy);
    }
    var radiance = hit.rgb;
    if hit.a < 0.99 {
        radiance = mix(env_fallback(p, n, r, rough), hit.rgb, hit.a);
    }
    // Rare very bright hits on blurry surfaces become sparkling noise; tame them.
    let limit = mix(64.0, 2.0, smoothstep(0.05, 0.4, rough));
    radiance *= min(1.0, limit / max(luma(radiance), 1e-4));
    return vec4f(lit + spec.rgb * radiance, 1.0);
}
