// Particles: camera-facing sprites. Smoke and dust are lit per particle (sun with shadow,
// sky, lights); flames and sparks glow. Premultiplied alpha, so one blend mode covers both
// see-through smoke (alpha > 0) and pure glow (alpha = 0). Soft edges where they meet geometry.

@group(1) @binding(0) var puffs: texture_2d<f32>; // 2×2 atlas of soft cloud shapes
@group(1) @binding(1) var t_depth: texture_depth_2d;

// Must match `ParticleGpu` in render.rs.
struct Inst {
    @location(0) pos_size: vec4f,  // xyz, w = diameter now
    @location(1) vel_life: vec4f,  // xyz = velocity, w = age / life (0..1)
    @location(2) color: vec4f,     // rgb (linear), a = opacity
    @location(3) params: vec4f,    // kind, glow, seed, unused
}

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,      // premultiplied rgb, a = coverage
    @location(2) @interpolate(flat) kind_dist: vec4f, // kind, distance to camera, radius, atlas cell
}

fn corner(i: u32) -> vec2f {
    var c = array<vec2f, 6>(vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, 1.0));
    return c[i];
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Inst) -> VsOut {
    let kind = i32(inst.params.x + 0.5);
    let glow = inst.params.y;
    let seed = inst.params.z;
    let life = inst.vel_life.w;
    let center = inst.pos_size.xyz;
    let size = inst.pos_size.w;
    let c = corner(vi);
    let to_cam = g.cam_pos.xyz - center;
    let dist = length(to_cam);
    let fwd = -to_cam / max(dist, 1e-4);
    var right = cross(fwd, vec3f(0.0, 1.0, 0.0));
    right = select(normalize(right), vec3f(1.0, 0.0, 0.0), dot(right, right) < 1e-6);
    let up = cross(right, fwd);

    var world: vec3f;
    if kind == 2 {
        // Sparks: a thin streak along the velocity.
        let v = inst.vel_life.xyz;
        let speed = length(v);
        let axis = select(up, v / max(speed, 1e-4), speed > 0.01);
        var side = cross(axis, fwd);
        side = select(normalize(side), right, dot(side, side) < 1e-6);
        let len = size + speed * 0.035;
        world = center + axis * c.y * len * 0.5 + side * c.x * size * 0.5;
    } else {
        let spin = seed * 6.2831853 + life * (seed - 0.5) * 2.0;
        let rot = vec2f(c.x * cos(spin) - c.y * sin(spin), c.x * sin(spin) + c.y * cos(spin));
        world = center + (right * rot.x + up * rot.y) * size * 0.5;
    }

    // Fade in quickly and out over the life.
    var alpha = inst.color.a * clamp(life * 12.0, 0.0, 1.0);
    var rgb: vec3f;
    var coverage: f32;
    if kind == 1 {
        let hot = vec3f(1.0, 0.82, 0.45);
        let mid = vec3f(1.0, 0.35, 0.06);
        let cool = vec3f(0.30, 0.05, 0.02);
        let fc = select(mix(mid, cool, clamp((life - 0.35) / 0.65, 0.0, 1.0)), mix(hot, mid, life / 0.35), life < 0.35);
        alpha *= 1.0 - life;
        rgb = fc * glow * alpha;
        coverage = alpha * 0.15;
    } else if kind == 2 {
        alpha = 1.0 - life * life;
        rgb = inst.color.rgb * glow * alpha;
        coverage = 0.0;
    } else {
        if kind == 0 {
            alpha *= pow(1.0 - life, 1.4);
        } else {
            alpha *= clamp((1.0 - life) * 5.0, 0.0, 1.0);
        }
        // Lighting, once per particle corner: sun with a coarse shadow, sky, lights.
        let sun_vis = visible(center, g.to_sun.xyz, 40.0, 1, 40);
        let phase = mix(1.0, phase_hg(dot(fwd, g.to_sun.xyz), 0.5), select(0.6, 0.0, kind == 3));
        var light = g.sun_color.rgb * sun_vis * phase * 0.8 + sky_irradiance(vec3f(0.0, 1.0, 0.0)) * 0.9;
        if kind == 3 {
            light = g.sun_color.rgb * sun_vis * 0.6 + sky_irradiance(vec3f(0.0, 1.0, 0.0));
        }
        let count = u32(g.misc.y);
        for (var i = 0u; i < count; i++) {
            light += light_at(i, center).rgb;
        }
        rgb = inst.color.rgb * light * alpha;
        coverage = alpha;
    }
    let cell = floor(seed * 4.0);
    return VsOut(g.view_proj * vec4f(world, 1.0), c * 0.5 + 0.5, vec4f(rgb, coverage), vec4f(f32(kind), dist, size * 0.5, cell));
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    let kind = i32(in.kind_dist.x + 0.5);
    let depth = textureLoad(t_depth, vec2i(in.clip.xy), 0);
    var scene = 1e5;
    if depth < 1.0 {
        scene = length(world_at(in.clip.xy, depth) - g.cam_pos.xyz);
    }
    let behind = scene - in.kind_dist.y;
    var shape: f32;
    if kind == 2 {
        let q = in.uv * 2.0 - 1.0;
        shape = exp(-q.x * q.x * 4.0) * (1.0 - q.y * q.y);
        if behind < 0.0 {
            discard;
        }
    } else if kind == 3 {
        let q = abs(in.uv * 2.0 - 1.0);
        shape = 1.0 - smoothstep(0.75, 1.0, max(q.x, q.y));
        if behind < 0.0 {
            discard;
        }
    } else {
        let cell = vec2f(in.kind_dist.w % 2.0, floor(in.kind_dist.w / 2.0));
        shape = textureSampleLevel(puffs, lin, (cell + in.uv) * 0.5, 0.0).r;
        // Soft particles: fade out where the sprite cuts into geometry.
        shape *= clamp(behind / max(in.kind_dist.z * 0.6, 0.05), 0.0, 1.0);
    }
    return vec4f(in.color.rgb * shape, in.color.a * shape);
}
