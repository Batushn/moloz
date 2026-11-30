//! GPU storage for body voxels: one shared pool of 8×8×8 bricks plus, per body, a table
//! saying which pool slot holds each of its bricks (0 = empty brick, nothing stored).
//!
//! Memory follows what is actually there (a hollow or sparse 512³ body costs its surface,
//! not 128 MB), and adding or removing a body never creates or destroys GPU textures, so
//! debris from explosions does not churn the driver's allocator. `gbuffer.wgsl` reads it.

use crate::volume::Volume;
use glam::{IVec3, UVec3};

pub const BRICK: u32 = 8;
/// Pool width and height in bricks; it grows in depth.
const POOL_XY: u32 = 64;
/// Deepest the pool may grow, in bricks (a 3D texture is at most 2048 texels deep).
const POOL_MAX_Z: u32 = 256;

pub struct BrickPool {
    pub tex: wgpu::Texture,
    pub tables: wgpu::Buffer,
    pub bind: wgpu::BindGroup,
    layout: wgpu::BindGroupLayout,
    depth: u32,
    free: Vec<u32>,
    next: u32,
    table_cap: u32,
    table_top: u32,
    table_free: Vec<(u32, u32)>,
    full_warned: bool,
}

/// A body's place in the pool.
pub struct BodyBricks {
    pub dims: UVec3,
    pub table: u32,
    /// Pool slot + 1 per brick (0 = empty), mirrored in the GPU table.
    pub slots: Vec<u32>,
}

fn pool_texture(device: &wgpu::Device, depth: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("brick pool"),
        size: wgpu::Extent3d { width: POOL_XY * BRICK, height: POOL_XY * BRICK, depth_or_array_layers: depth * BRICK },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::R8Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn table_buffer(device: &wgpu::Device, entries: u32) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("brick tables"),
        size: entries as u64 * 4,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

fn bind(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, tex: &wgpu::Texture, tables: &wgpu::Buffer) -> wgpu::BindGroup {
    let view = tex.create_view(&Default::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("brick pool"),
        layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }, wgpu::BindGroupEntry { binding: 1, resource: tables.as_entire_binding() }],
    })
}

impl BrickPool {
    pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let fs = wgpu::ShaderStages::VERTEX_FRAGMENT;
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("brick pool"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: fs,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D3, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: fs,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        })
    }

    pub fn new(device: &wgpu::Device, layout: wgpu::BindGroupLayout) -> Self {
        let depth = 8;
        let tex = pool_texture(device, depth);
        let table_cap = 1 << 16;
        let tables = table_buffer(device, table_cap);
        let bind = bind(device, &layout, &tex, &tables);
        Self { tex, tables, bind, layout, depth, free: Vec::new(), next: 0, table_cap, table_top: 0, table_free: Vec::new(), full_warned: false }
    }

    /// (bytes reserved on the GPU, bytes holding bricks, bytes of tables).
    pub fn memory(&self) -> (u64, u64, u64) {
        let slot = (BRICK * BRICK * BRICK) as u64;
        let reserved = (POOL_XY * POOL_XY * self.depth) as u64 * slot;
        let used = (self.next as u64 - self.free.len() as u64) * slot;
        (reserved, used, self.table_cap as u64 * 4)
    }

    fn origin(slot: u32) -> IVec3 {
        IVec3::new((slot % POOL_XY) as i32, ((slot / POOL_XY) % POOL_XY) as i32, (slot / (POOL_XY * POOL_XY)) as i32) * BRICK as i32
    }

    fn alloc_slot(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Option<u32> {
        if let Some(s) = self.free.pop() {
            return Some(s);
        }
        if self.next >= POOL_XY * POOL_XY * self.depth {
            if self.depth >= POOL_MAX_Z {
                if !self.full_warned {
                    log::warn!("brick pool is full ({} MB); some voxels will not be drawn", self.memory().0 >> 20);
                    self.full_warned = true;
                }
                return None;
            }
            // Grow: a deeper texture, old bricks copied over.
            let depth = (self.depth * 2).min(POOL_MAX_Z);
            let tex = pool_texture(device, depth);
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_texture_to_texture(
                self.tex.as_image_copy(),
                tex.as_image_copy(),
                wgpu::Extent3d { width: POOL_XY * BRICK, height: POOL_XY * BRICK, depth_or_array_layers: self.depth * BRICK },
            );
            queue.submit([enc.finish()]);
            self.tex = tex;
            self.depth = depth;
            self.bind = bind(device, &self.layout, &self.tex, &self.tables);
        }
        self.next += 1;
        Some(self.next - 1)
    }

    fn alloc_table(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, len: u32) -> u32 {
        if let Some(i) = self.table_free.iter().position(|&(_, l)| l >= len) {
            let (off, l) = self.table_free[i];
            if l == len {
                self.table_free.swap_remove(i);
            } else {
                self.table_free[i] = (off + len, l - len);
            }
            return off;
        }
        if self.table_top + len > self.table_cap {
            let mut cap = self.table_cap;
            while self.table_top + len > cap {
                cap *= 2;
            }
            let tables = table_buffer(device, cap);
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(&self.tables, 0, &tables, 0, self.table_top as u64 * 4);
            queue.submit([enc.finish()]);
            self.tables = tables;
            self.table_cap = cap;
            self.bind = bind(device, &self.layout, &self.tex, &self.tables);
        }
        self.table_top += len;
        self.table_top - len
    }

    /// Room for a body of `size` voxels, all bricks empty.
    pub fn add_body(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, size: UVec3) -> BodyBricks {
        let dims = (size + BRICK - 1) / BRICK;
        let n = dims.x * dims.y * dims.z;
        let table = self.alloc_table(device, queue, n);
        let slots = vec![0u32; n as usize];
        queue.write_buffer(&self.tables, table as u64 * 4, bytemuck::cast_slice(&slots));
        BodyBricks { dims, table, slots }
    }

    pub fn remove_body(&mut self, b: BodyBricks) {
        self.free.extend(b.slots.iter().filter(|&&s| s != 0).map(|s| s - 1));
        self.table_free.push((b.table, b.slots.len() as u32));
        if self.table_free.len() > 256 {
            self.coalesce();
        }
    }

    fn coalesce(&mut self) {
        self.table_free.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(self.table_free.len());
        for (off, len) in self.table_free.drain(..) {
            match out.last_mut() {
                Some(last) if last.0 + last.1 == off => last.1 += len,
                _ => out.push((off, len)),
            }
        }
        if let Some(&(off, len)) = out.last() {
            if off + len == self.table_top {
                self.table_top = off;
                out.pop();
            }
        }
        self.table_free = out;
    }

    /// Uploads the bricks of `volume` covering voxels `lo..=hi`: empty bricks give their
    /// slot back, the rest are written into the pool. Returns how many bricks were written.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, b: &mut BodyBricks, volume: &Volume, lo: IVec3, hi: IVec3) -> usize {
        let size = volume.size().as_ivec3();
        let data = volume.data();
        let (blo, bhi): (IVec3, IVec3) = (lo.max(IVec3::ZERO) >> 3i32, hi.min(size - 1) >> 3i32);
        let dims = b.dims.as_ivec3();
        let mut buf = [0u8; 512];
        let mut written = 0;
        for bz in blo.z..=bhi.z {
            for by in blo.y..=bhi.y {
                let row_start = (bx_index(dims, IVec3::new(blo.x, by, bz))) as usize;
                for bx in blo.x..=bhi.x {
                    let base = IVec3::new(bx, by, bz) * 8;
                    let mut any = false;
                    for z in 0..8 {
                        for y in 0..8 {
                            let (vy, vz) = (base.y + y, base.z + z);
                            let dst = ((z * 8 + y) * 8) as usize;
                            if vy >= size.y || vz >= size.z {
                                buf[dst..dst + 8].fill(0);
                                continue;
                            }
                            let start = (base.x + size.x * (vy + size.y * vz)) as usize;
                            let n = (size.x - base.x).min(8) as usize;
                            buf[dst..dst + n].copy_from_slice(&data[start..start + n]);
                            buf[dst + n..dst + 8].fill(0);
                            any |= buf[dst..dst + n].iter().any(|&v| v != 0);
                        }
                    }
                    let i = bx_index(dims, IVec3::new(bx, by, bz)) as usize;
                    if !any {
                        if b.slots[i] != 0 {
                            self.free.push(b.slots[i] - 1);
                            b.slots[i] = 0;
                        }
                        continue;
                    }
                    if b.slots[i] == 0 {
                        match self.alloc_slot(device, queue) {
                            Some(s) => b.slots[i] = s + 1,
                            None => continue,
                        }
                    }
                    let o = Self::origin(b.slots[i] - 1);
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo { texture: &self.tex, mip_level: 0, origin: wgpu::Origin3d { x: o.x as u32, y: o.y as u32, z: o.z as u32 }, aspect: wgpu::TextureAspect::All },
                        &buf,
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(8), rows_per_image: Some(8) },
                        wgpu::Extent3d { width: 8, height: 8, depth_or_array_layers: 8 },
                    );
                    written += 1;
                }
                // This row of the table changed: write it.
                let row_end = row_start + (bhi.x - blo.x + 1) as usize;
                queue.write_buffer(&self.tables, (b.table as u64 + row_start as u64) * 4, bytemuck::cast_slice(&b.slots[row_start..row_end]));
            }
        }
        written
    }
}

fn bx_index(dims: IVec3, b: IVec3) -> i32 {
    b.x + dims.x * (b.y + dims.y * b.z)
}
