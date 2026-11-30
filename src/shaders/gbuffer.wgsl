// G-buffer pass. Each body is drawn as its bounding box; the fragment shader walks a ray
// through the body's voxel grid and writes what it hits. Voxels live in a shared pool of
// 8×8×8 bricks (brickpool.rs); each body has a table of its bricks, 0 = empty, which the
// ray skips in one step, so big hollow bodies stay cheap.

struct BodyU {
    model: mat4x4f,     // voxel units -> world
    inv_model: mat4x4f, // world -> voxel units
    size: vec4f,        // xyz = grid size in voxels, w = per-body random seed
    flags: vec4f,       // x = 1 when the body is not aligned to the world grid
    prev_model: mat4x4f, // voxel units -> world, last frame (for motion vectors)
    table: vec4u,        // x = offset of this body's brick table, yzw = its size in bricks
}

@group(1) @binding(0) var<uniform> body: BodyU;
@group(2) @binding(0) var pool: texture_3d<u32>;
@group(2) @binding(1) var<storage, read> tables: array<u32>;

const POOL_XY: u32 = 64u;

// Pool slot + 1 holding brick `b` of this body (0 = empty brick).
fn brick_slot(b: vec3i) -> u32 {
    let d = vec3i(body.table.yzw);
    return tables[body.table.x + u32(b.x + d.x * (b.y + d.y * b.z))];
}

// Voxel corner of a pool slot (1-based, as stored in the table).
fn slot_origin(slot: u32) -> vec3i {
    let s = slot - 1u;
    return vec3i(i32(s % POOL_XY), i32((s / POOL_XY) % POOL_XY), i32(s / (POOL_XY * POOL_XY))) * 8;
}

fn voxel(c: vec3i) -> u32 {
    let slot = brick_slot(c >> vec3u(3u));
    if slot == 0u {
        return 0u;
    }
    return textureLoad(pool, slot_origin(slot) + (c & vec3i(7)), 0).r;
}

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
}

@vertex
fn vs(@location(0) pos: vec3f) -> VsOut {
    let w = body.model * vec4f(pos * body.size.xyz, 1.0);
    return VsOut(g.view_proj * w, w.xyz);
}

struct FsOut {
    @location(0) albedo: vec4f, // rgb = linear colour, a = material id / 255
    @location(1) normal: vec4f, // xyz = world normal, w = body seed in 0..1, +1 if not grid aligned
    @location(2) dist: f32,     // distance from the camera along the view ray, 0 = sky
    @location(3) motion: vec2f, // screen uv now minus screen uv last frame
    @builtin(frag_depth) depth: f32,
}

fn solid(c: vec3i) -> bool {
    if any(c < vec3i(0)) || any(c >= vec3i(body.size.xyz)) {
        return false;
    }
    return voxel(c) != 0u;
}

// Rounds one edge direction of a voxel face. `axis` is a tangent of the face, `f` the hit
// position along it inside the voxel (0..1). Returns how far to lean the normal along `axis`:
// outwards over an exposed edge, inwards where a neighbouring voxel forms an inner corner.
fn bevel_axis(cell: vec3i, axis: vec3i, f: f32, n: vec3i, width: f32) -> vec3f {
    let s = select(1, -1, f < 0.5);
    let dist = min(f, 1.0 - f);
    if dist >= width {
        return vec3f(0.0);
    }
    let w = 1.0 - dist / width;
    let nb = cell + axis * s;
    if solid(nb + n) {
        return -vec3f(axis * s) * w * w;
    }
    if !solid(nb) {
        return vec3f(axis * s) * w * w;
    }
    return vec3f(0.0);
}

@fragment
fn fs(in: VsOut) -> FsOut {
    let ro = g.cam_pos.xyz;
    let rd = normalize(in.world - ro);
    let o = (body.inv_model * vec4f(ro, 1.0)).xyz;
    let dm = (body.inv_model * vec4f(rd, 0.0)).xyz; // voxels per metre along the ray
    let dl = length(dm);
    var d = dm / dl;                                 // unit length: t is counted in voxels
    d = select(d, vec3f(1e-6), abs(d) < vec3f(1e-6));
    let size = body.size.xyz;
    let isize = vec3i(size);

    // Where does the ray enter and leave the bounding box?
    let inv = 1.0 / d;
    let t1 = -o * inv;
    let t2 = (size - o) * inv;
    let tmin = min(t1, t2);
    let tmax = max(t1, t2);
    let t_near = max(max(tmin.x, tmin.y), tmin.z);
    let t_far = min(min(tmax.x, tmax.y), tmax.z);
    if t_near > t_far || t_far < 0.0 {
        discard;
    }
    var t = max(t_near, 0.0);
    var mask = vec3f(0.0);
    if t_near > 0.0 {
        if tmin.x >= tmin.y && tmin.x >= tmin.z { mask = vec3f(1.0, 0.0, 0.0); }
        else if tmin.y >= tmin.z { mask = vec3f(0.0, 1.0, 0.0); }
        else { mask = vec3f(0.0, 0.0, 1.0); }
    }
    let toward = step(vec3f(0.0), d);

    var mat = 0u;
    var cell = vec3i(0);
    var last_brick = vec3i(-1);
    var brick_full = false;
    var brick_origin = vec3i(0);
    let max_steps = isize.x + isize.y + isize.z + 8;
    for (var i = 0; i < max_steps; i++) {
        let q = o + d * (t + 0.001);
        cell = vec3i(floor(q));
        if any(cell < vec3i(0)) || any(cell >= isize) {
            break;
        }
        let b = cell >> vec3u(3u);
        if any(b != last_brick) {
            last_brick = b;
            let slot = brick_slot(b);
            brick_full = slot != 0u;
            if brick_full {
                brick_origin = slot_origin(slot);
            }
        }
        // Step to the far side of the current cell: a whole brick if it is empty.
        var base = vec3f(b * 8);
        var cs = 8.0;
        if brick_full {
            mat = textureLoad(pool, brick_origin + (cell & vec3i(7)), 0).r;
            if mat != 0u {
                break;
            }
            base = vec3f(cell);
            cs = 1.0;
        }
        let exit = (base + toward * cs - o) * inv;
        if exit.x <= exit.y && exit.x <= exit.z { mask = vec3f(1.0, 0.0, 0.0); t = exit.x; }
        else if exit.y <= exit.z { mask = vec3f(0.0, 1.0, 0.0); t = exit.y; }
        else { mask = vec3f(0.0, 0.0, 1.0); t = exit.z; }
        if t > t_far {
            break;
        }
    }
    if mat == 0u {
        discard;
    }

    var n_local = -mask * sign(d);
    if dot(mask, mask) == 0.0 {
        n_local = -d; // camera is inside a solid voxel
    }
    let pl = o + d * t;
    let t_world = t / dl;
    let px_voxels = t_world * g.outline_color.w / g.misc.w;

    // Rounded voxels: lean the normal near edges. Fades out when voxels get tiny on screen.
    let bevel = g.style_c.x * clamp(1.5 - px_voxels * 3.0, 0.0, 1.0);
    if bevel > 0.001 && dot(mask, mask) > 0.0 {
        let f = fract(pl);
        let ni = vec3i(n_local);
        var bend = vec3f(0.0);
        if mask.x == 0.0 { bend += bevel_axis(cell, vec3i(1, 0, 0), f.x, ni, bevel); }
        if mask.y == 0.0 { bend += bevel_axis(cell, vec3i(0, 1, 0), f.y, ni, bevel); }
        if mask.z == 0.0 { bend += bevel_axis(cell, vec3i(0, 0, 1), f.z, ni, bevel); }
        n_local = normalize(n_local + bend * 0.9);
    }
    let n = normalize((body.model * vec4f(n_local, 0.0)).xyz);
    let world = ro + rd * t_world;

    var color = textureLoad(palette, vec2i(i32(mat), 0), 0).rgb;

    // Per-voxel brightness variation.
    let h = hash13(vec3f(cell) + body.size.w * 17.0);
    color *= 1.0 + (h - 0.5) * 2.0 * g.style_b.x * vec3f(1.0, 0.75, 0.45);

    // Darken along voxel edges; fades out once voxels get smaller than a few pixels.
    let fr = abs(fract(pl) - 0.5) * (1.0 - mask);
    let edge = smoothstep(0.40, 0.5, max(max(fr.x, fr.y), fr.z));
    // (Thin lines alias into shimmer, so they are gone well before a voxel gets small.)
    color *= 1.0 - edge * g.style_b.y * clamp(1.5 - px_voxels * 14.0, 0.0, 1.0);

    let clip = g.view_proj * vec4f(world, 1.0);
    // Where this surface point was on screen last frame, so TAA follows moving bodies.
    let prev = g.prev_view_proj * (body.prev_model * vec4f(pl, 1.0));
    let prev_uv = vec2f(prev.x / prev.w * 0.5 + 0.5, 0.5 - prev.y / prev.w * 0.5);
    let motion = in.clip.xy * g.screen.zw - prev_uv;
    return FsOut(vec4f(color, f32(mat) / 255.0), vec4f(n, fract(body.size.w) + body.flags.x), t_world, motion, clip.z / clip.w);
}
