// For each occupancy column, the index of its top solid cell + 1 (0 = nothing): rain and
// snow fall only above it, surfaces at or above it are open to the sky. Compute; not
// prepended with common.wgsl.

@group(0) @binding(0) var occ: texture_3d<f32>;
@group(0) @binding(1) var out_top: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn columns(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(occ, 0);
    if id.x >= dims.x || id.y >= dims.z {
        return;
    }
    var top = 0.0;
    // Walk down in steps of 4 cells (level 2) and look closer only where something is.
    var y = i32(dims.y) - 1;
    loop {
        if y < 0 {
            break;
        }
        let coarse = vec3i(i32(id.x) >> 2u, y >> 2u, i32(id.y) >> 2u);
        if textureLoad(occ, coarse, 2).r <= 0.0 {
            y = (y & ~3) - 1;
            continue;
        }
        if textureLoad(occ, vec3i(i32(id.x), y, i32(id.y)), 0).r > 0.0 {
            top = f32(y + 1);
            break;
        }
        y -= 1;
    }
    textureStore(out_top, vec2i(id.xy), vec4f(top, 0.0, 0.0, 0.0));
}
