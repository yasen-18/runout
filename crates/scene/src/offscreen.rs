//! A target without a window, for tests and `scene-shot`.

use std::sync::{Arc, Mutex, PoisonError};

use runout_desktop::scene::Target;

use crate::Error;

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// As in runout_desktop's `render.rs`, so that memory measured here means something.
const MAX_BINDINGS: u32 = 10_000;
/// A room's big pictures get memory of their own above this size and give it back with the room.
/// With blocks of up to 64 MB, about 130 MB stay behind after a few changes of the room.
const MEMORY_BLOCKS: std::ops::Range<u64> = 1024 * 1024..8 * 1024 * 1024;

pub struct Offscreen {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    size: (u32, u32),
    /// First thing the GPU complained about.
    complaint: Arc<Mutex<Option<String>>>,
    pub adapter: String,
}

impl Offscreen {
    pub fn new(size: (u32, u32)) -> Result<Self, Error> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        }))?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("offscreen"),
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                memory_hints: wgpu::MemoryHints::Manual {
                    suballocated_device_memory_block_size: MEMORY_BLOCKS,
                },
                required_limits: wgpu::Limits {
                    max_non_sampler_bindings: MAX_BINDINGS,
                    ..Default::default()
                },
                ..Default::default()
            }))?;
        let complaint = Arc::new(Mutex::new(None));
        let sink = complaint.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert(error.to_string());
        }));
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: extent(size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Ok(Self {
            device,
            queue,
            texture,
            size,
            complaint,
            adapter: adapter.get_info().name,
        })
    }

    pub fn target(&self) -> Target<'_> {
        Target {
            device: &self.device,
            queue: &self.queue,
            format: FORMAT,
            size: self.size,
        }
    }

    pub fn view(&self) -> wgpu::TextureView {
        self.texture.create_view(&Default::default())
    }

    /// Waits for the GPU, so that queued frames do not pile up.
    pub fn finish(&self) -> Result<(), Error> {
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        match &*self
            .complaint
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            Some(complaint) => Err(complaint.clone().into()),
            None => Ok(()),
        }
    }

    /// BGRA rows, top first.
    pub fn read(&self) -> Result<Vec<u8>, Error> {
        let row = self.size.0 * 4;
        let padded_row = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read back"),
            size: u64::from(padded_row) * u64::from(self.size.1),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: None,
                },
            },
            extent(self.size),
        );
        self.queue.submit([encoder.finish()]);
        let bytes = read_buffer(&self.device, &buffer)?;
        self.finish()?;
        Ok(bytes
            .chunks_exact(padded_row as usize)
            .flat_map(|padded| &padded[..row as usize])
            .copied()
            .collect())
    }
}

fn extent(size: (u32, u32)) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size.0,
        height: size.1,
        depth_or_array_layers: 1,
    }
}

/// Waits for the GPU and returns the buffer's contents.
pub(crate) fn read_buffer(device: &wgpu::Device, buffer: &wgpu::Buffer) -> Result<Vec<u8>, Error> {
    let (sender, receiver) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    device.poll(wgpu::PollType::wait_indefinitely())?;
    receiver.recv()??;
    let bytes = buffer.slice(..).get_mapped_range()?.to_vec();
    buffer.unmap();
    Ok(bytes)
}
