// Rain streaks and snowflakes in a box around the camera, drawn into their own layer that
// post.wgsl lays over the image. Every drop's position comes from its index and the time,
// so nothing is simulated on the CPU. Drops under a roof (the shelter map) are not drawn,
// and drops behind geometry are cut off against the G-buffer distance.

@group(1) @binding(0) var t_dist: texture_2d<f32>;

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) params: vec4f, // distance to camera, opacity, kind (0 rain, 1 snow), unused
    @location(2) color: vec3f,
}

fn hash11(n: u32) -> vec3f {
    var q = vec3u(n, n * 1664525u + 1013904223u, n ^ 0x9E3779B9u) * vec3u(1597334673u, 3812015801u, 2798796415u);
    q = (q.x ^ q.y ^ q.z) * vec3u(1597334673u, 3812015801u, 2798796415u);
    return vec3f(q) / 4294967295.0;
}

fn corner(i: u32) -> vec2f {
    var c = array<vec2f, 6>(vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, -1.0), vec2f(1.0, 1.0), vec2f(-1.0, 1.0));
    return c[i];
}

fn hidden() -> VsOut {
    return VsOut(vec4f(2.0, 2.0, 2.0, 1.0), vec2f(0.0), vec4f(0.0), vec3f(0.0));
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    // Instances [0, rain count) are raindrops, the rest snowflakes.
    let rain_n = u32(g.precip.x);
    let snow = ii >= rain_n;
    let h = hash11(ii * 7u + select(0u, 99991u, snow));
    let cam = g.cam_pos.xyz;
    let t = g.cam_pos.w;
    let wind = g.wind.xyz;
    var box = vec3f(26.0, 16.0, 26.0);
    var vel = vec3f(wind.x, -9.0 - h.y * 2.5, wind.z);
    if snow {
        box = vec3f(18.0, 12.0, 18.0);
        let sway = vec3f(sin(t * 1.3 + h.x * 40.0), 0.0, cos(t * 1.1 + h.z * 40.0)) * 0.35;
        vel = vec3f(wind.x * 0.8, -0.9 - h.y * 0.5, wind.z * 0.8) + sway;
    }
    // World-fixed drops wrapped into a box that follows the camera.
    let start = h * box * 7.0 + vel * t;
    let rel = (fract((start - cam) / box + 0.5) - 0.5) * box + vec3f(0.0, box.y * 0.2, 0.0);
    let p = cam + rel;
    let dist = length(rel);
    if dist < 0.25 || (has_water() && p.y < g.water.x && water_covers(p.xz)) {
        return hidden();
    }
    // Under a roof: nothing falls here.
    let c = (p - g.occ_origin.xyz) / g.occ_origin.w;
    if all(c.xz >= vec2f(0.0)) && all(c.xz < g.occ_dims.xz) && c.y < textureLoad(shelter, vec2i(c.xz), 0).r {
        return hidden();
    }

    let to_cam = normalize(cam - p);
    let px = max(dist * g.outline_color.w, 1e-4); // metres one pixel covers there
    let k = corner(vi);
    var world: vec3f;
    var opacity: f32;
    var color: vec3f;
    let amb = select(sky_irradiance(vec3f(0.0, 1.0, 0.0)), gi_fast(p, vec3f(0.0, 1.0, 0.0)), g.gi.w > 0.0);
    let sun = g.sun_color.rgb * cloud_shadow(p) * max(g.to_sun.y, 0.0);
    let flash = vec3f(0.75, 0.8, 1.0) * g.flash.w * 2.5;
    if snow {
        let size = max(0.012 + h.x * 0.012, px * 1.3);
        var right = cross(to_cam, vec3f(0.0, 1.0, 0.0));
        right = select(normalize(right), vec3f(1.0, 0.0, 0.0), dot(right, right) < 1e-6);
        let up = cross(right, to_cam);
        world = p + (right * k.x + up * k.y) * size;
        opacity = 0.85 * min(1.0, (0.012 + h.x * 0.012) / (px * 1.3));
        color = vec3f(0.95) * (amb * 1.1 + sun * 0.6 + flash);
    } else {
        // A streak as long as the drop falls in ~1.5 frames, at least a pixel wide.
        let dir = normalize(vel);
        let len = length(vel) * 0.022;
        var side = cross(dir, to_cam);
        side = select(normalize(side), vec3f(1.0, 0.0, 0.0), dot(side, side) < 1e-6);
        let width = max(0.0015, px * 0.9);
        world = p + dir * k.y * len * 0.5 + side * k.x * width;
        opacity = 0.32 * min(1.0, 0.0015 / (px * 0.9) + 0.25);
        color = amb * 1.4 + sun * 0.25 + flash;
    }
    // Thin out towards the edge of the box and right in front of the eyes.
    let edge = max(abs(rel.x) / box.x, abs(rel.z) / box.z) * 2.0;
    opacity *= (1.0 - smoothstep(0.65, 1.0, edge)) * smoothstep(0.25, select(1.2, 2.5, snow), dist);
    var out: VsOut;
    out.clip = g.view_proj * vec4f(world, 1.0);
    out.uv = k;
    out.params = vec4f(dist, opacity, select(0.0, 1.0, snow), 0.0);
    out.color = color;
    return out;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    let scene = textureLoad(t_dist, vec2i(in.clip.xy), 0).r;
    if scene > 0.0 && scene < in.params.x {
        discard;
    }
    var a: f32;
    if in.params.z > 0.5 {
        a = smoothstep(1.0, 0.3, length(in.uv));
    } else {
        // Soft across, tapered at both ends.
        a = smoothstep(1.0, 0.0, abs(in.uv.x)) * smoothstep(1.0, 0.4, abs(in.uv.y));
    }
    a *= in.params.y;
    return vec4f(in.color * a, a);
}
