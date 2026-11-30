// Lighting pass: full screen. Physically based shading of the G-buffer: the sun with soft
// shadows traced through the occupancy grid, point and spot lights, sky light with ambient
// occlusion, emissive materials, and caustics under water.
// Writes the lit colour and, separately, how much of the environment each pixel reflects;
// reflect.wgsl fills in what is reflected.

@group(1) @binding(0) var t_albedo: texture_2d<f32>;
@group(1) @binding(1) var t_normal: texture_2d<f32>;
@group(1) @binding(2) var t_dist: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

// Cheap ambient occlusion: sample the occupancy mips at growing distances along the normal.
fn ambient_occlusion(p: vec3f, n: vec3f) -> f32 {
    let vs = g.occ_origin.w;
    let extent = g.occ_dims.xyz * vs;
    var occlusion = 0.0;
    for (var i = 0; i < 4; i++) {
        let lvl = f32(i);
        let d = vs * 1.5 * exp2(lvl);
        let uvw = (p + n * d - g.occ_origin.xyz) / extent;
        let s = textureSampleLevel(occ, lin, uvw, lvl).r;
        occlusion += s / (1.0 + lvl * 0.6);
    }
    return clamp(1.0 - occlusion * 0.55 * g.ground.w, 0.0, 1.0);
}

struct Out {
    @location(0) lit: vec4f,
    @location(1) spec: vec4f, // rgb = share of the environment reflected, a = roughness
}

@fragment
fn fs(@builtin(position) frag: vec4f) -> Out {
    let px = vec2i(frag.xy);
    let rd = pixel_ray(frag.xy);
    let t = textureLoad(t_dist, px, 0).r;
    if t <= 0.0 {
        return Out(vec4f(sky(rd), 1.0), vec4f(0.0));
    }
    let alb = textureLoad(t_albedo, px, 0);
    let nrm = textureLoad(t_normal, px, 0);
    let n = nrm.xyz;
    let vs = g.occ_origin.w;
    let p = g.cam_pos.xyz + rd * t;
    let v = -rd;
    let nv = max(dot(n, v), 1e-4);

    let props = textureLoad(palette, vec2i(i32(round(alb.a * 255.0)), 1), 0);
    let rough = clamp(props.x, 0.03, 1.0);
    let metal = clamp(props.y, 0.0, 1.0);
    let base = alb.rgb;
    let f0 = mix(vec3f(0.04), base, metal);
    let diffuse = base * (1.0 - metal);
    let noise = ign(frag.xy);
    // Bodies that are not aligned to the grid are stamped into it only approximately,
    // so their rays start further out to avoid shadowing themselves.
    let start = p + n * vs * select(1.05, 2.0, nrm.w >= 1.0);

    // Sun, with soft shadows from jittered rays inside the sun's cone.
    let L = g.to_sun.xyz;
    let ndl = max(dot(n, L), 0.0);
    var shadow = 0.0;
    if ndl > 0.0 {
        let samples = i32(g.sun_color.w);
        let up = select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(L.y) > 0.9);
        let tx = normalize(cross(up, L));
        let ty = cross(L, tx);
        for (var i = 0; i < samples; i++) {
            let u = (f32(i) + noise) / f32(samples);
            let a = (f32(i) * 0.618034 + fract(noise * 7.13)) * 6.2831853;
            let r = sqrt(u) * g.to_sun.w;
            let dir = normalize(L + (tx * cos(a) + ty * sin(a)) * r);
            shadow += visible(start, dir, 80.0, 0, 160);
        }
        shadow /= f32(samples);
    }
    var sun = g.sun_color.rgb;
    if under_water(p) {
        // Light reaching the bottom is dimmed by the water above and focused into caustics.
        let depth = g.water.x - p.y;
        let absorb = exp(-depth / g.water.y * vec3f(1.6, 0.85, 0.6));
        let along = p.xz + L.xz * depth / max(L.y, 0.2);
        sun *= absorb * (0.3 + 1.4 * caustics(along, g.cam_pos.w));
    }
    var color = sun * ndl * shadow * brdf(n, v, L, rough, f0, diffuse);

    // Point and spot lights.
    let count = u32(g.misc.y);
    for (var i = 0u; i < count; i++) {
        let li = light_at(i, p);
        if li.w <= 0.0 {
            continue;
        }
        let ld = (lights[i].pos_range.xyz - p) / li.w;
        let nl = dot(n, ld);
        if nl <= 0.0 {
            continue;
        }
        var vis = 1.0;
        if lights[i].color.w > 0.5 {
            vis = visible(start, ld, max(li.w - vs * 2.5, 0.0), 0, 128);
        }
        color += li.rgb * vis * nl * brdf(n, v, ld, rough, f0, diffuse);
    }

    // Sky light, with ambient occlusion. Where the sun does not reach, it leans to the tint.
    let ao = ambient_occlusion(p, n);
    var ambient = sky_irradiance(n) * ao;
    ambient *= mix(g.shadow_tint.rgb, vec3f(1.0), ndl * shadow);
    let env = env_brdf(f0, rough, nv);
    color += diffuse * ambient * (1.0 - env);
    color += base * props.z;

    // Specular occlusion: crevices reflect less of the sky.
    let spec_occ = clamp(pow(nv + ao, exp2(-16.0 * rough - 1.0)) - 1.0 + ao, 0.0, 1.0);
    return Out(vec4f(color, 1.0), vec4f(env * spec_occ, rough));
}
