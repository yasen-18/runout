//! A spinning test disc: the smallest useful scene.

use std::time::{Duration, Instant};

use crate::render::SurfaceMode;
use crate::scene::{Next, Scene, Target};

/// 33 1/3 turns a minute.
const RADIANS_PER_SECOND: f64 = 100.0 / 3.0 / 60.0 * std::f64::consts::TAU;

/// Longer gaps mean drawing was paused, and the record then carries on from where it was.
const LONGEST_STEP: Duration = Duration::from_millis(100);

/// Record angle driven by elapsed time, never by frame count.
#[derive(Clone, Copy, Debug, Default)]
pub struct Spin {
    angle: f64,
}

impl Spin {
    pub fn advance(&mut self, elapsed: Duration) {
        self.angle = (self.angle + RADIANS_PER_SECOND * elapsed.as_secs_f64())
            .rem_euclid(std::f64::consts::TAU);
    }

    pub fn angle(&self) -> f32 {
        self.angle as f32
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniform {
    size: [f32; 2],
    centre: [f32; 2],
    radius: f32,
    angle: f32,
    padding: [f32; 2],
}

impl Uniform {
    fn new(size: (u32, u32), angle: f32) -> Self {
        let (width, height) = (size.0 as f32, size.1 as f32);
        Self {
            size: [width, height],
            centre: [width / 2.0, height / 2.0],
            radius: width.min(height) * 0.3,
            angle,
            padding: [0.0; 2],
        }
    }
}

struct Resources {
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    bindings: wgpu::BindGroup,
}

pub struct Disc {
    background: wgpu::Color,
    /// Drawn once and then left alone, like a paused record.
    pub still: bool,
    spin: Spin,
    previous: Option<Instant>,
    resources: Option<Resources>,
}

impl Disc {
    /// `angle` is where the record starts, in radians.
    pub fn new(mode: SurfaceMode, angle: f64) -> Self {
        Self {
            background: background(mode),
            still: false,
            spin: Spin { angle },
            previous: None,
            resources: None,
        }
    }
}

fn background(mode: SurfaceMode) -> wgpu::Color {
    match mode {
        SurfaceMode::Visual => wgpu::Color::TRANSPARENT,
        SurfaceMode::Opaque | SurfaceMode::Layered => wgpu::Color {
            r: 0.17,
            g: 0.20,
            b: 0.24,
            a: 1.0,
        },
    }
}

impl Scene for Disc {
    fn prepare(&mut self, target: &Target<'_>) -> Result<(), String> {
        let device = target.device;
        let shader = device.create_shader_module(wgpu::include_wgsl!("disc.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("disc"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target.format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("disc"),
            size: size_of::<Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("disc"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        self.resources = Some(Resources {
            pipeline,
            uniforms,
            bindings,
        });
        Ok(())
    }

    fn draw(
        &mut self,
        target: &Target<'_>,
        view: &wgpu::TextureView,
        now: Instant,
    ) -> Result<Next, String> {
        let resources = self.resources.as_ref().ok_or("draw before prepare")?;
        let elapsed = self
            .previous
            .replace(now)
            .map_or(Duration::ZERO, |previous| {
                now.saturating_duration_since(previous)
            });
        if !self.still {
            self.spin.advance(elapsed.min(LONGEST_STEP));
        }

        let uniform = Uniform::new(target.size, self.spin.angle());
        target
            .queue
            .write_buffer(&resources.uniforms, 0, bytemuck::bytes_of(&uniform));
        let mut encoder = target.device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("disc"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(self.background),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&resources.pipeline);
        pass.set_bind_group(0, &resources.bindings, &[]);
        pass.draw(0..4, 0..1);
        drop(pass);
        target.queue.submit([encoder.finish()]);
        Ok(if self.still {
            Next::WhenWoken
        } else {
            Next::Vsync
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spin_does_not_depend_on_frame_rate() {
        let mut fast = Spin::default();
        let mut slow = Spin::default();
        for _ in 0..1000 {
            fast.advance(Duration::from_millis(1));
        }
        for _ in 0..10 {
            slow.advance(Duration::from_millis(100));
        }
        assert!((fast.angle() - slow.angle()).abs() < 1e-4);
        // 33 1/3 rpm is 200 degrees a second.
        assert!((fast.angle().to_degrees() - 200.0).abs() < 0.01);
    }
}
