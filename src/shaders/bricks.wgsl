// Marks which 8×8×8 bricks of a body contain any voxel. Run after voxels are uploaded,
// over the bricks that changed. Not prepended with common.wgsl.

@group(0) @binding(0) var vol: texture_3d<u32>;
@group(0) @binding(1) var bricks: texture_storage_3d<r32uint, write>;
@group(0) @binding(2) var<uniform> first: vec4i; // first brick to update

@compute @workgroup_size(4, 4, 4)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let b = vec3i(id) + first.xyz;
    if any(b >= vec3i(textureDimensions(bricks))) {
        return;
    }
    let size = vec3i(textureDimensions(vol));
    let lo = b * 8;
    let hi = min(lo + 8, size);
    for (var z = lo.z; z < hi.z; z++) {
        for (var y = lo.y; y < hi.y; y++) {
            for (var x = lo.x; x < hi.x; x++) {
                if textureLoad(vol, vec3i(x, y, z), 0).r != 0u {
                    textureStore(bricks, b, vec4u(1u, 0u, 0u, 0u));
                    return;
                }
            }
        }
    }
    textureStore(bricks, b, vec4u(0u));
}
