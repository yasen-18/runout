//! Draws a `DrawList` with wgpu, into the overlay or into an image for checking.

use crate::draw::{ClearInstance, DrawList, LipInstance, SpeckInstance};
use bytemuck::Pod;
use std::error::Error;
use std::marker::PhantomData;

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// An instance whose surfaces are DirectComposition visuals, the only kind with per-pixel transparency.
pub fn create_instance() -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::DX12;
    descriptor.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
    wgpu::Instance::new(descriptor)
}

/// One kind of instance: its pipeline and a buffer that grows when needed.
struct Batch<T> {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    label: &'static str,
    instance: PhantomData<T>,
}

impl<T: Pod> Batch<T> {
    fn new(
        shared: &Shared,
        label: &'static str,
        attributes: &[wgpu::VertexAttribute],
        blend: Option<wgpu::BlendState>,
    ) -> Self {
        let vertex_entry = format!("{label}_vertex");
        let fragment_entry = format!("{label}_fragment");
        let pipeline = shared
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(shared.layout),
                vertex: wgpu::VertexState {
                    module: shared.shader,
                    entry_point: Some(&vertex_entry),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<T>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shared.shader,
                    entry_point: Some(&fragment_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        Self {
            pipeline,
            buffer: instance_buffer::<T>(shared.device, label, 256),
            label,
            instance: PhantomData,
        }
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, instances: &[T]) {
        if instances.is_empty() {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(instances);
        if bytes.len() as u64 > self.buffer.size() {
            // Never drop instances: a missing clear rectangle would let snow show over a window.
            let capacity = instances.len().next_power_of_two();
            self.buffer = instance_buffer::<T>(device, self.label, capacity);
        }
        queue.write_buffer(&self.buffer, 0, bytes);
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, count: usize) {
        if count > 0 {
            pass.set_pipeline(&self.pipeline);
            pass.set_vertex_buffer(0, self.buffer.slice(..));
            pass.draw(0..4, 0..count as u32);
        }
    }
}

fn instance_buffer<T>(device: &wgpu::Device, label: &str, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (capacity * size_of::<T>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

struct Shared<'a> {
    device: &'a wgpu::Device,
    shader: &'a wgpu::ShaderModule,
    layout: &'a wgpu::PipelineLayout,
}

pub struct Renderer {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_name: String,
    bindings: wgpu::BindGroup,
    specks: Batch<SpeckInstance>,
    lips: Batch<LipInstance>,
    clears: Batch<ClearInstance>,
}

impl Renderer {
    /// `width` and `height` are the size of every target this renderer will draw to.
    pub fn new(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        width: u32,
        height: u32,
    ) -> Result<(Self, wgpu::Adapter), Box<dyn Error>> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: surface,
            ..Default::default()
        }))?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("snow"),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            }))?;

        let shader = device.create_shader_module(wgpu::include_wgsl!("snow.wgsl"));
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("view"),
            size: 8,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scale = [2.0 / width as f32, 2.0 / height as f32];
        queue.write_buffer(&uniform, 0, bytemuck::bytes_of(&scale));
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view"),
            layout: &bind_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("snow"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });

        let shared = Shared {
            device: &device,
            shader: &shader,
            layout: &layout,
        };
        let over = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let specks = Batch::new(
            &shared,
            "speck",
            &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32, 2 => Float32],
            over,
        );
        let lips = Batch::new(
            &shared,
            "lip",
            &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32, 2 => Float32x2],
            over,
        );
        let clears = Batch::new(
            &shared,
            "clear",
            &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2],
            None,
        );
        let renderer = Self {
            adapter_name: adapter.get_info().name,
            device,
            queue,
            bindings,
            specks,
            lips,
            clears,
        };
        Ok((renderer, adapter))
    }

    pub fn upload(&mut self, list: &DrawList) {
        self.specks.upload(&self.device, &self.queue, &list.specks);
        self.lips.upload(&self.device, &self.queue, &list.lips);
        self.clears.upload(&self.device, &self.queue, &list.clears);
    }

    /// Draws the uploaded list. `list` supplies the counts, so pass the one just uploaded.
    pub fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        list: &DrawList,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("snow"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_bind_group(0, &self.bindings, &[]);
        self.specks.draw(&mut pass, list.specks.len());
        self.lips.draw(&mut pass, list.lips.len());
        // Last, so that nothing can end up over a window.
        self.clears.draw(&mut pass, list.clears.len());
    }

    /// Draws into an image and returns it as top-down premultiplied BGRA.
    pub fn read_back(
        &mut self,
        list: &DrawList,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, Box<dyn Error>> {
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("readback"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: stride as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        self.upload(list);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.draw(&mut encoder, &target.create_view(&Default::default()), list);
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            size,
        );
        self.queue.submit([encoder.finish()]);

        let (sender, receiver) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            // The receiver only goes away if polling failed, which is reported below.
            let _ = sender.send(result);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        receiver.recv()??;
        let mapped = buffer.get_mapped_range(..)?;
        Ok(mapped
            .chunks_exact(stride as usize)
            .flat_map(|row| &row[..width as usize * 4])
            .copied()
            .collect())
    }
}
