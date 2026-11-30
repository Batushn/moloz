// UI pass: rounded rectangles and text, drawn over the finished frame.

@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) local: vec2f,
    @location(3) half: vec2f,
    @location(4) radius: vec2f,
}

@vertex
fn vs(
    @location(0) pos: vec2f,
    @location(1) uv: vec2f,
    @location(2) color: vec4f,
    @location(3) local: vec2f,
    @location(4) half: vec2f,
    @location(5) radius: vec2f,
) -> VsOut {
    let ndc = vec2f(pos.x * g.output.z * 2.0 - 1.0, 1.0 - pos.y * g.output.w * 2.0);
    return VsOut(vec4f(ndc, 0.0, 1.0), uv, color, local, half, radius);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    var alpha = in.color.a * textureSample(atlas, atlas_sampler, in.uv).r;
    if in.radius.x >= 0.0 {
        // Signed distance to a rounded box gives smooth corners and edges.
        let q = abs(in.local) - in.half + in.radius.x;
        let d = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - in.radius.x;
        alpha *= clamp(0.5 - d, 0.0, 1.0);
    }
    return vec4f(in.color.rgb, alpha);
}
