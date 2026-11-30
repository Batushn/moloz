// Lighting pass: full screen. Physically based shading of the G-buffer: the sun with soft
// shadows traced through the occupancy grid (and dimmed by clouds), point and spot lights,
// global illumination from the probe grid (or flat sky light) with ambient occlusion,
// emissive materials, caustics under water, wet and snowy surfaces, lightning. Sky pixels
// get the clouds from clouds.wgsl.
// Writes the lit colour and, separately, how much of the environment each pixel reflects;
// reflect.wgsl fills in what is reflected.

@group(1) @binding(0) var t_albedo: texture_2d<f32>;
@group(1) @binding(1) var t_normal: texture_2d<f32>;
@group(1) @binding(2) var t_dist: texture_2d<f32>;
@group(1) @binding(3) var t_clouds: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    return fullscreen(vi);
}

// Level 0 of the occupancy grid holds material ids, so it is filtered by hand as solid / empty.
fn solid_filtered(q: vec3f) -> f32 {
    let c = q - 0.5;
    let b = vec3i(floor(c));
    let f = c - floor(c);
    var s = 0.0;
    for (var k = 0; k < 8; k++) {
        let o = vec3i(k & 1, (k >> 1) & 1, (k >> 2) & 1);
        let w = select(1.0 - f, f, o == vec3i(1));
        let cell = clamp(b + o, vec3i(0), vec3i(g.occ_dims.xyz) - 1);
        s += select(0.0, 1.0, textureLoad(occ, cell, 0).r > 0.0) * w.x * w.y * w.z;
    }
    return s;
}

// Cheap ambient occlusion: sample the occupancy mips at growing distances along the normal.
fn ambient_occlusion(p: vec3f, n: vec3f) -> f32 {
    let vs = g.occ_origin.w;
    let extent = g.occ_dims.xyz * vs;
    var occlusion = solid_filtered((p + n * vs * 1.5 - g.occ_origin.xyz) / vs);
    for (var i = 1; i < 4; i++) {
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
        var sky_c = sky(rd);
        if g.clouds.x > 0.0 {
            var c: vec4f;
            if g.clouds_b.w > 0.0 {
                c = textureSampleLevel(t_clouds, lin, frag.xy * g.screen.zw, 0.0);
            } else {
                c = clouds_flat(rd);
            }
            sky_c = sky_c * c.a + c.rgb;
        }
        return Out(vec4f(sky_c, 1.0), vec4f(0.0));
    }
    let alb = textureLoad(t_albedo, px, 0);
    let nrm = textureLoad(t_normal, px, 0);
    var n = nrm.xyz;
    let vs = g.occ_origin.w;
    let p = g.cam_pos.xyz + rd * t;
    let v = -rd;

    let props = textureLoad(palette, vec2i(i32(round(alb.a * 255.0)), 1), 0);
    var rough = clamp(props.x, 0.03, 1.0);
    var metal = clamp(props.y, 0.0, 1.0);
    var base = alb.rgb;
    var glow = props.z;

    // Weather on surfaces the sky reaches: rain darkens and glosses them (puddles on flat
    // ground, with ripples while it rains), snow covers what faces up.
    let wet = g.weather.x;
    let snowy = g.weather.y;
    var open_sky = 1.0;
    if wet > 0.0 || snowy > 0.0 || g.flash.w > 0.0 {
        open_sky = select(sky_open(p + n * vs * 0.5), 0.0, under_water(p));
    }
    if wet > 0.0 && open_sky > 0.0 {
        let porous = 1.0 - metal;
        base *= mix(1.0, 0.6, wet * porous);
        rough = mix(rough, rough * 0.35, wet);
        if n.y > 0.9 {
            let blot = textureSampleLevel(noise_tex, wrap, vec3f(p.xz * 0.045, 0.53), 0.0).r;
            let puddle = smoothstep(0.62, 0.5, blot + (1.0 - wet) * 0.45) * wet;
            rough = mix(rough, 0.03, puddle);
            base *= mix(1.0, 0.8, puddle);
            if g.weather.z > 0.0 {
                let tilt = rain_ripples(p.xz, g.cam_pos.w) * puddle;
                n = normalize(n + vec3f(tilt.x, 0.0, tilt.y));
            }
        }
    }
    if snowy > 0.0 && open_sky > 0.0 {
        let patchy = textureSampleLevel(noise_tex, wrap, vec3f(p.xz * 0.11, 0.29), 0.0).g;
        let cover = smoothstep(0.0, 0.2, snowy * 1.4 - patchy * 0.4) * smoothstep(0.6, 0.95, n.y);
        base = mix(base, vec3f(0.9, 0.92, 0.96), cover);
        rough = mix(rough, 0.75, cover);
        metal = mix(metal, 0.0, cover);
        glow *= 1.0 - cover;
    }
    let nv = max(dot(n, v), 1e-4);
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
    var sun = g.sun_color.rgb * cloud_shadow(p);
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
        let lit = li.rgb * nl * brdf(n, v, ld, rough, f0, diffuse);
        // Shadow rays only for light that would show.
        if lights[i].color.w > 0.5 && luma(lit) > 0.002 {
            color += lit * visible(start, ld, max(li.w - vs * 2.5, 0.0), 0, 128);
        } else if lights[i].color.w <= 0.5 {
            color += lit;
        }
    }

    // Light from all around: the GI probes (sky plus bounced light) or the flat sky light,
    // with ambient occlusion for the small-scale detail. Where the sun does not reach, it
    // leans to the tint.
    let ao = ambient_occlusion(p, n);
    var irradiance: vec3f;
    if g.gi.w > 0.0 {
        irradiance = gi_irradiance(p, n);
    } else {
        irradiance = sky_irradiance(n);
    }
    if g.flash.w > 0.0 {
        irradiance += vec3f(0.75, 0.8, 1.0) * g.flash.w * 3.0 * (dot(n, g.flash.xyz) * 0.4 + 0.6) * mix(0.15, 1.0, open_sky);
    }
    var ambient = irradiance * ao;
    ambient *= mix(g.shadow_tint.rgb, vec3f(1.0), ndl * shadow);
    let env = env_brdf(f0, rough, nv);
    if i32(g.shadow_tint.w + 0.5) == 5 {
        return Out(vec4f(irradiance * ao, 1.0), vec4f(0.0));
    }
    color += diffuse * ambient * (1.0 - env);
    color += base * glow;

    // Specular occlusion: crevices reflect less of the sky.
    let spec_occ = clamp(pow(nv + ao, exp2(-16.0 * rough - 1.0)) - 1.0 + ao, 0.0, 1.0);
    return Out(vec4f(color, 1.0), vec4f(env * spec_occ, rough));
}
