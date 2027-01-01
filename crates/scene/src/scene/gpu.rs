//! Pipelines, timing and small helpers that do not depend on which room is shown.

use glam::DMat3;
use runout_desktop::scene::Target;

use crate::Error;
use crate::motion::RECENT;

/// The picture, the cover's two states and the sleeves of the stack.
pub const ARTS: usize = 1 + 2 + RECENT;
pub const FIRST_ART_BINDING: u32 = 6;
/// The lights and then the masks for the area of the stack.
pub const STACK_BINDINGS: [u32; 2] = [
    FIRST_ART_BINDING + ARTS as u32,
    FIRST_ART_BINDING + ARTS as u32 + 1,
];
/// The light on the mark of the volume knob.
pub const KNOB_BINDING: u32 = FIRST_ART_BINDING + ARTS as u32 + 2;

/// Milliseconds on the GPU.
#[derive(Clone, Copy, Debug)]
pub struct GpuTime {
    /// Redrawing the kept picture, if this frame did, and which part of the screen that was.
    pub composite: Option<(f64, f64)>,
    /// Copying it and drawing the label.
    pub frame: f64,
}

pub struct Pipelines {
    pub room: wgpu::RenderPipeline,
    /// The same over what is already there, as much as the blend constant says.
    pub room_over: wgpu::RenderPipeline,
    pub label: wgpu::RenderPipeline,
    /// As `room_over`.
    pub label_over: wgpu::RenderPipeline,
    pub copy: wgpu::RenderPipeline,
    /// As `room_over`.
    pub fade: wgpu::RenderPipeline,
    pub text: wgpu::RenderPipeline,
    pub lyrics: wgpu::RenderPipeline,
}

impl Pipelines {
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        room: &wgpu::BindGroupLayout,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("../room.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("room"),
            bind_group_layouts: &[Some(room)],
            immediate_size: 0,
        });
        let one = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("copy"),
            entries: &[layout_entry(0, flat_picture())],
        });
        let copying = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("copy"),
            bind_group_layouts: &[Some(&one)],
            immediate_size: 0,
        });
        let make = |vertex, fragment, layout, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let over = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let part = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Constant,
            dst_factor: wgpu::BlendFactor::OneMinusConstant,
            operation: wgpu::BlendOperation::Add,
        };
        let partly = Some(wgpu::BlendState {
            color: part,
            alpha: part,
        });
        Self {
            room: make("vertex", "fragment_room", Some(&layout), format, None),
            room_over: make("vertex", "fragment_room", Some(&layout), format, partly),
            label: make("vertex", "fragment_label", Some(&layout), format, None),
            label_over: make("vertex", "fragment_label", Some(&layout), format, partly),
            copy: make("vertex", "fragment_copy", Some(&copying), format, None),
            fade: make("vertex", "fragment_copy", Some(&copying), format, partly),
            text: make("vertex", "fragment_text", None, format, over),
            lyrics: make("vertex", "fragment_lyrics", None, format, over),
        }
    }
}

fn layout_entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty,
        count: None,
    }
}

fn picture(view_dimension: wgpu::TextureViewDimension) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: true },
        view_dimension,
        multisampled: false,
    }
}

fn flat_picture() -> wgpu::BindingType {
    picture(wgpu::TextureViewDimension::D2)
}

/// Shared by the room and label pipelines, so written out instead of derived from one of them.
pub fn room_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
    let uniform = wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let mut entries = vec![
        layout_entry(0, uniform),
        layout_entry(1, picture(wgpu::TextureViewDimension::D2Array)),
        layout_entry(2, picture(wgpu::TextureViewDimension::D2Array)),
        layout_entry(3, picture(wgpu::TextureViewDimension::D3)),
        layout_entry(4, sampler),
        layout_entry(5, sampler),
    ];
    entries.extend(
        (FIRST_ART_BINDING..)
            .take(ARTS)
            .map(|i| layout_entry(i, flat_picture())),
    );
    let part = picture(wgpu::TextureViewDimension::D2Array);
    entries.extend(STACK_BINDINGS.map(|i| layout_entry(i, part)));
    entries.push(layout_entry(KNOB_BINDING, part));
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("room"),
        entries: &entries,
    })
}

/// Two timestamps around each of the two passes.
pub struct Timer {
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    readable: wgpu::Buffer,
    /// Share of the screen redrawn by the last frame, if any.
    pub composited: Option<f64>,
}

impl Timer {
    pub fn new(device: &wgpu::Device) -> Option<Self> {
        device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
            .then(|| {
                let buffer = |label, usage| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some(label),
                        size: 32,
                        usage: usage | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                };
                Self {
                    queries: device.create_query_set(&wgpu::QuerySetDescriptor {
                        label: Some("time"),
                        ty: wgpu::QueryType::Timestamp,
                        count: 4,
                    }),
                    resolved: buffer(
                        "time",
                        wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                    ),
                    readable: buffer("time to read", wgpu::BufferUsages::MAP_READ),
                    composited: None,
                }
            })
    }

    pub fn writes(&self, first: u32) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(first),
            end_of_pass_write_index: Some(first + 1),
        }
    }

    pub fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        // Queries of a pass that was skipped must not be read.
        let first = if self.composited.is_some() { 0 } else { 2 };
        // A resolve has to start at a multiple of 256 bytes, so the frame's times go first when
        // they are alone and are moved into place by the copy.
        encoder.resolve_query_set(&self.queries, first..4, &self.resolved, 0);
        let start = u64::from(first) * 8;
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &self.readable, start, 32 - start);
    }
}

impl Timer {
    /// Times of the last frame. Waits for the GPU.
    pub fn read(&self, target: &Target<'_>) -> Result<GpuTime, Error> {
        let bytes = crate::offscreen::read_buffer(target.device, &self.readable)?;
        let ticks: Vec<u64> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|tick| u64::from_le_bytes(*tick))
            .collect();
        let period = f64::from(target.queue.get_timestamp_period()) / 1e6;
        let span = |from: usize| ticks[from + 1].saturating_sub(ticks[from]) as f64 * period;
        Ok(GpuTime {
            composite: self.composited.map(|share| (span(0), share)),
            frame: span(2),
        })
    }
}

pub fn begin<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

pub fn extent(width: u32, height: u32, depth_or_array_layers: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers,
    }
}

pub fn texture(
    device: &wgpu::Device,
    label: &str,
    (width, height, layers): (u32, u32, u32),
    dimension: wgpu::TextureDimension,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent(width, height, layers),
        mip_level_count: 1,
        sample_count: 1,
        dimension,
        texture_binding_view_dimension: None,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

pub fn array_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// Fills one layer; `pixels` holds exactly `size` of them.
pub fn write_layer(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    layer: u32,
    size: (u32, u32),
    pixels: &[u8],
) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            origin: wgpu::Origin3d {
                x: 0,
                y: 0,
                z: layer,
            },
            ..texture.as_image_copy()
        },
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some((pixels.len() / size.1 as usize) as u32),
            rows_per_image: None,
        },
        extent(size.0, size.1, 1),
    );
}

/// Uploads are freed only once the GPU has used them. Waiting keeps them from piling up.
pub fn free_upload_memory(target: &Target<'_>) {
    target.queue.submit([]);
    // An error here means a lost device, which the caller notices by itself.
    let _ = target.device.poll(wgpu::PollType::wait_indefinitely());
}

pub fn view_entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

pub fn sampler_entry(binding: u32, sampler: &wgpu::Sampler) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::Sampler(sampler),
    }
}

/// Columns padded to four values, as WGSL lays out `mat3x3f`.
pub fn uniform_matrix(matrix: &DMat3) -> [[f32; 4]; 3] {
    matrix
        .to_cols_array_2d()
        .map(|[x, y, z]| [x as f32, y as f32, z as f32, 0.0])
}
