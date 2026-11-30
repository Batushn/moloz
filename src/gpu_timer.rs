//! GPU time per render pass, measured with timestamp queries. Results arrive a frame or two
//! late (the GPU is read back without stalling). Only works when the GPU supports
//! `TIMESTAMP_QUERY`; otherwise `Renderer::timings` stays empty.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

const FREE: u8 = 0;
const PENDING: u8 = 1;
const MAPPED: u8 = 2;

struct Slot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    used: Vec<bool>,
}

pub struct GpuTimer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: Vec<Slot>,
    period_ns: f32,
    names: &'static [&'static str],
    /// Scopes written during the frame being recorded.
    pub used: Vec<bool>,
    /// Smoothed milliseconds per scope.
    pub results: Vec<f32>,
    /// Smoothed milliseconds from the start of the first pass to the end of the last,
    /// including the gaps between passes that no scope covers.
    pub frame_ms: f32,
    /// The latest whole-frame measurement, unsmoothed.
    pub last_frame_ms: f32,
}

impl GpuTimer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, names: &'static [&'static str]) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let count = names.len() as u32 * 2;
        let set = device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("timestamps"), ty: wgpu::QueryType::Timestamp, count });
        let bytes = count as u64 * 8;
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("timestamps resolve"),
            size: bytes,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..3)
            .map(|_| Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("timestamps readback"),
                    size: bytes,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
                used: vec![false; names.len()],
            })
            .collect();
        Some(Self { set, resolve, slots, period_ns: queue.get_timestamp_period(), names, used: vec![false; names.len()], results: vec![0.0; names.len()], frame_ms: 0.0, last_frame_ms: 0.0 })
    }

    pub fn query_set(&self) -> &wgpu::QuerySet {
        &self.set
    }

    pub fn names(&self) -> &'static [&'static str] {
        self.names
    }

    /// Copies this frame's timestamps towards a free readback buffer. Returns the slot used.
    pub fn resolve(&mut self, enc: &mut wgpu::CommandEncoder) -> Option<usize> {
        let slot = self.slots.iter().position(|s| s.state.load(Ordering::Acquire) == FREE)?;
        let n = self.names.len() as u32 * 2;
        enc.resolve_query_set(&self.set, 0..n, &self.resolve, 0);
        enc.copy_buffer_to_buffer(&self.resolve, 0, &self.slots[slot].buffer, 0, n as u64 * 8);
        self.slots[slot].used.clone_from(&self.used);
        Some(slot)
    }

    /// Call after the frame was submitted.
    pub fn after_submit(&mut self, slot: Option<usize>) {
        let Some(slot) = slot else { return };
        let s = &self.slots[slot];
        s.state.store(PENDING, Ordering::Release);
        let state = s.state.clone();
        s.buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            state.store(if r.is_ok() { MAPPED } else { FREE }, Ordering::Release);
        });
    }

    /// Picks up finished readbacks. Call once per frame (after a device poll).
    pub fn collect(&mut self) {
        for s in &self.slots {
            if s.state.load(Ordering::Acquire) != MAPPED {
                continue;
            }
            {
                let data = s.buffer.slice(..).get_mapped_range().expect("timestamp buffer is mapped");
                let ticks: &[u64] = bytemuck::cast_slice(&data);
                let (mut first, mut last) = (u64::MAX, 0u64);
                for (i, used) in s.used.iter().enumerate() {
                    if *used {
                        first = first.min(ticks[i * 2]);
                        last = last.max(ticks[i * 2 + 1]);
                    }
                }
                if last > first {
                    let ms = (last - first) as f64 * self.period_ns as f64 / 1e6;
                    if ms < 1000.0 {
                        self.last_frame_ms = ms as f32;
                        self.frame_ms = self.frame_ms * 0.9 + ms as f32 * 0.1;
                    }
                }
                for (i, used) in s.used.iter().enumerate() {
                    if !used {
                        self.results[i] *= 0.9;
                        continue;
                    }
                    let (a, b) = (ticks[i * 2], ticks[i * 2 + 1]);
                    let ms = b.wrapping_sub(a) as f64 * self.period_ns as f64 / 1e6;
                    if (0.0..1000.0).contains(&ms) {
                        self.results[i] = self.results[i] * 0.9 + ms as f32 * 0.1;
                    }
                }
            }
            s.buffer.unmap();
            s.state.store(FREE, Ordering::Release);
        }
    }

    /// Forgets the smoothing history (use before a benchmark).
    pub fn reset(&mut self) {
        self.frame_ms = 0.0;
        self.results.fill(0.0);
    }
}
