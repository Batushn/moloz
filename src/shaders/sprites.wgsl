// Sprites into the G-buffer: each sprite is a card in the x-y plane; its pixels come from
// the sprite atlas (rg = normal x, y; a = material id) read without filtering, so pixel
// art stays crisp. Written like voxels (colour from the palette, normal, distance, motion),
// so lighting, shadows, GI, reflections and fog treat sprites like everything else.

@group(1) @binding(0) var atlas: texture_2d<f32>;

struct Inst {
    @location(0) corner: vec4f, // xyz = bottom-left corner in the world, w = facing (1 or -1)
    @location(1) size: vec4f,   // card width, height (metres), frame width, height (pixels)
    @location(2) rect: vec4f,   // xy = frame position in the atlas (pixels), z = tilt (radians)
    @location(3) prev: vec4f,   // xyz = last frame's corner
    @location(4) xform: vec4f,  // xy = pivot (the sprite's position), zw = squash
}

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) world: vec3f,
    @location(2) @interpolate(flat) frame: vec4f, // facing, frame width, frame height, unused
    @location(3) @interpolate(flat) rect: vec2f,
    @location(4) @interpolate(flat) shift: vec3f, // movement since last frame
    @location(5) @interpolate(flat) tilt: f32,
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Inst) -> VsOut {
    var quad = array<vec2f, 6>(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
    let c = quad[vi];
    var world = inst.corner.xyz + vec3f(c.x * inst.size.x, c.y * inst.size.y, 0.0);
    // Lean and squash about the pivot.
    let d = (world.xy - inst.xform.xy) * inst.xform.zw;
    let s = sin(inst.rect.z);
    let k = cos(inst.rect.z);
    world = vec3f(inst.xform.xy + vec2f(d.x * k - d.y * s, d.x * s + d.y * k), world.z);
    var out: VsOut;
    out.clip = g.view_proj * vec4f(world, 1.0);
    out.uv = c;
    out.world = world;
    out.frame = vec4f(inst.corner.w, inst.size.z, inst.size.w, 0.0);
    out.rect = inst.rect.xy;
    out.shift = inst.corner.xyz - inst.prev.xyz;
    out.tilt = inst.rect.z;
    return out;
}

struct FsOut {
    @location(0) albedo: vec4f,
    @location(1) normal: vec4f,
    @location(2) dist: f32,
    @location(3) motion: vec2f,
}

@fragment
fn fs(in: VsOut) -> FsOut {
    let fw = i32(in.frame.y);
    let fh = i32(in.frame.z);
    var col = clamp(i32(floor(in.uv.x * f32(fw))), 0, fw - 1);
    if in.frame.x < 0.0 {
        col = fw - 1 - col;
    }
    let row = clamp(fh - 1 - i32(floor(in.uv.y * f32(fh))), 0, fh - 1);
    let t = textureLoad(atlas, vec2i(in.rect) + vec2i(col, row), 0);
    let mat = u32(round(t.a * 255.0));
    if mat == 0u {
        discard;
    }
    let nx = (t.r * 255.0 - 127.0) / 127.0 * in.frame.x;
    let ny = (t.g * 255.0 - 127.0) / 127.0;
    let nz = sqrt(max(1.0 - nx * nx - ny * ny, 0.0));
    let s = sin(in.tilt);
    let k = cos(in.tilt);
    let n = normalize(vec3f(nx * k - ny * s, nx * s + ny * k, nz));
    let color = textureLoad(palette, vec2i(i32(mat), 0), 0).rgb;
    let prev = g.prev_view_proj * vec4f(in.world - in.shift, 1.0);
    let prev_uv = vec2f(prev.x / prev.w * 0.5 + 0.5, 0.5 - prev.y / prev.w * 0.5);
    let motion = in.clip.xy * g.screen.zw - prev_uv;
    // normal.w >= 1 marks surfaces off the voxel grid: lighting starts its shadow rays further out.
    return FsOut(vec4f(color, f32(mat) / 255.0), vec4f(n, 1.5), length(in.world - g.cam_pos.xyz), motion);
}
