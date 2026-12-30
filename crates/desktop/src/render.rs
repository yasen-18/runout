//! Draws the spinning test disc with wgpu on its own thread.

use std::num::NonZeroIsize;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};

use crate::tree::WindowId;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// 33 1/3 turns a minute.
const RADIANS_PER_SECOND: f64 = 100.0 / 3.0 / 60.0 * std::f64::consts::TAU;

/// Display-space colour format. An sRGB format would encode after premultiplying, which the
/// desktop compositor does not expect.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// Give up (and let the session rebuild the window) after this many failures in a row.
const MAX_FAILURES: u32 = 20;

/// How the picture reaches the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceMode {
    /// Swap chain on the window itself. Cannot be transparent.
    Opaque,
    /// DirectComposition visual with premultiplied alpha.
    Visual,
    /// Swap chain on a WS_EX_LAYERED window. Kept to document what it can and cannot do.
    Layered,
}

/// Lets other threads pause or stop a render thread. Safe to call from a window procedure:
/// the lock is only ever held for a few instructions.
#[derive(Default)]
pub struct Control {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    stop: bool,
    window_lost: bool,
    hold: bool,
    lose_device: bool,
    frames: u64,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    pub fn stop(&self) {
        self.update(|state| state.stop = true);
    }

    /// The window is gone, so nothing may be presented to it any more.
    pub fn mark_window_lost(&self) {
        self.update(|state| {
            state.window_lost = true;
            state.stop = true;
        });
    }

    pub fn hold(&self, hold: bool) {
        self.update(|state| state.hold = hold);
    }

    /// Test hook: destroy the GPU device to exercise recovery.
    pub fn lose_device(&self) {
        self.update(|state| state.lose_device = true);
    }

    pub fn is_stopped(&self) -> bool {
        self.lock().stop
    }

    pub fn window_lost(&self) -> bool {
        self.lock().window_lost
    }

    pub fn frames(&self) -> u64 {
        self.lock().frames
    }

    /// Blocks while held. Returns false when the thread should end.
    fn wait_until_drawable(&self) -> bool {
        let mut state = self.lock();
        while state.hold && !state.stop {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        !state.stop
    }

    /// Sleeps, but wakes at once when told to stop.
    fn pause(&self, time: Duration) {
        let state = self.lock();
        let _ = self
            .changed
            .wait_timeout_while(state, time, |state| !state.stop);
    }
}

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

/// `CurrentSurfaceTexture` without its payload, so the decision below can be tested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acquired {
    Success,
    Suboptimal,
    Timeout,
    Occluded,
    Outdated,
    Lost,
    Validation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Draw,
    DrawThenReconfigure,
    TryAgain,
    WaitThenTryAgain,
    Reconfigure,
    RecreateSurface,
    RecreateDevice,
}

pub fn next_step(acquired: Acquired, device_lost: bool) -> Step {
    if device_lost {
        return Step::RecreateDevice;
    }
    match acquired {
        Acquired::Success => Step::Draw,
        Acquired::Suboptimal => Step::DrawThenReconfigure,
        Acquired::Timeout => Step::TryAgain,
        Acquired::Occluded | Acquired::Validation => Step::WaitThenTryAgain,
        Acquired::Outdated => Step::Reconfigure,
        Acquired::Lost => Step::RecreateSurface,
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SceneUniform {
    size: [f32; 2],
    centre: [f32; 2],
    radius: f32,
    angle: f32,
    padding: [f32; 2],
}

impl SceneUniform {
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

/// Device and pipeline. Rebuilt from scratch if the device is lost.
struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    bindings: wgpu::BindGroup,
    device_lost: Arc<AtomicBool>,
    errors: Arc<AtomicU32>,
}

impl Gpu {
    fn new(mode: SurfaceMode) -> Result<Self, Error> {
        let presentation_system = match mode {
            SurfaceMode::Visual => wgpu::Dx12SwapchainKind::DxgiFromVisual,
            SurfaceMode::Opaque | SurfaceMode::Layered => wgpu::Dx12SwapchainKind::DxgiFromHwnd,
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            backend_options: wgpu::BackendOptions {
                dx12: wgpu::Dx12BackendOptions {
                    presentation_system,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        }))?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("desktop"),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            }))?;

        let device_lost = Arc::new(AtomicBool::new(false));
        let lost_flag = device_lost.clone();
        device.set_device_lost_callback(move |_, _| lost_flag.store(true, Ordering::Release));

        // The default handler panics; a window vanishing mid-frame must not do that.
        let errors = Arc::new(AtomicU32::new(0));
        let error_count = errors.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            if error_count.fetch_add(1, Ordering::AcqRel) == 0 {
                eprintln!("gpu error: {error}");
            }
        }));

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
                    format: FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene"),
            size: size_of::<SceneUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            pipeline,
            uniforms,
            bindings,
            device_lost,
            errors,
        })
    }

    fn is_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire)
    }

    fn draw(&self, target: &wgpu::Texture, angle: f32, background: wgpu::Color) {
        let scene = SceneUniform::new((target.width(), target.height()), angle);
        self.queue
            .write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&scene));
        let view = target.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("disc"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(background),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bindings, &[]);
        pass.draw(0..4, 0..1);
        drop(pass);
        self.queue.submit([encoder.finish()]);
    }

    fn surface(
        &self,
        window: WindowId,
        size: (u32, u32),
        mode: SurfaceMode,
    ) -> Result<wgpu::Surface<'static>, Error> {
        let handle = NonZeroIsize::new(window.0).ok_or("no window handle")?;
        // SAFETY: the window belongs to the thread that owns this renderer's `Control`, which
        // joins the render thread before destroying it. If Explorer destroys it first, the
        // handle goes stale and DXGI returns errors; it is not a pointer into our memory.
        let surface = unsafe {
            self.instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(
                        RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
                    ),
                    raw_window_handle: RawWindowHandle::Win32(Win32WindowHandle::new(handle)),
                })
        }?;
        self.configure(&surface, size, mode)?;
        Ok(surface)
    }

    fn configure(
        &self,
        surface: &wgpu::Surface<'_>,
        size: (u32, u32),
        mode: SurfaceMode,
    ) -> Result<(), Error> {
        let alpha_mode = match mode {
            SurfaceMode::Visual => wgpu::CompositeAlphaMode::PreMultiplied,
            SurfaceMode::Opaque | SurfaceMode::Layered => wgpu::CompositeAlphaMode::Opaque,
        };
        let offered = surface.get_capabilities(&self.adapter);
        // `configure` panics on unsupported values, so check first.
        if !offered.alpha_modes.contains(&alpha_mode) || !offered.formats.contains(&FORMAT) {
            return Err(format!("surface offers only {:?}", offered.alpha_modes).into());
        }
        surface.configure(
            &self.device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: FORMAT,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width: size.0.max(1),
                height: size.1.max(1),
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode,
                view_formats: vec![],
            },
        );
        Ok(())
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

#[derive(Clone, Copy, Debug, Default)]
pub struct Report {
    pub frames: u64,
    pub device_recoveries: u32,
    pub surface_recoveries: u32,
    pub skipped: u64,
}

/// One second of frame timing.
#[derive(Clone, Copy, Debug)]
pub struct FrameStats {
    pub fps: f64,
    pub longest: Duration,
}

/// Runs until `control` says stop. Returns an error if drawing cannot continue.
pub fn run(
    window: WindowId,
    size: (u32, u32),
    mode: SurfaceMode,
    control: &Control,
    mut on_second: impl FnMut(FrameStats),
) -> Result<Report, Error> {
    let mut gpu = Gpu::new(mode)?;
    let mut surface = Some(gpu.surface(window, size, mode)?);
    let mut report = Report::default();
    let mut spin = Spin::default();
    let mut failures = 0;
    let mut previous = Instant::now();
    let mut second = (previous, 0u32, Duration::ZERO);

    loop {
        let waiting_since = Instant::now();
        if !control.wait_until_drawable() {
            break;
        }
        if waiting_since.elapsed() > Duration::from_millis(50) {
            // Resume from where the record was, and keep the pause out of the statistics.
            previous = Instant::now();
            second = (previous, 0, Duration::ZERO);
        }
        if std::mem::take(&mut control.lock().lose_device) {
            gpu.device.destroy();
        }

        let acquired = match &surface {
            Some(surface) => surface.get_current_texture(),
            None => wgpu::CurrentSurfaceTexture::Lost,
        };
        let (kind, frame) = match acquired {
            wgpu::CurrentSurfaceTexture::Success(frame) => (Acquired::Success, Some(frame)),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (Acquired::Suboptimal, Some(frame)),
            wgpu::CurrentSurfaceTexture::Timeout => (Acquired::Timeout, None),
            wgpu::CurrentSurfaceTexture::Occluded => (Acquired::Occluded, None),
            wgpu::CurrentSurfaceTexture::Outdated => (Acquired::Outdated, None),
            wgpu::CurrentSurfaceTexture::Lost => (Acquired::Lost, None),
            wgpu::CurrentSurfaceTexture::Validation => (Acquired::Validation, None),
        };
        if frame.is_none() {
            // Device loss is only reported while polling, and a failed acquire may be its symptom.
            let _ = gpu.device.poll(wgpu::PollType::Poll);
        }
        let step = next_step(kind, gpu.is_lost());

        if let (Step::Draw | Step::DrawThenReconfigure, Some(frame)) = (step, frame) {
            let now = Instant::now();
            let elapsed = now - previous;
            previous = now;
            spin.advance(elapsed);

            let errors_before = gpu.errors.load(Ordering::Acquire);
            gpu.draw(&frame.texture, spin.angle(), background(mode));
            gpu.queue.present(frame);
            if gpu.errors.load(Ordering::Acquire) == errors_before {
                failures = 0;
                report.frames += 1;
                control.lock().frames += 1;
            } else {
                failures += 1;
            }

            second.1 += 1;
            second.2 = second.2.max(elapsed);
            let span = now - second.0;
            if span >= Duration::from_secs(1) {
                on_second(FrameStats {
                    fps: f64::from(second.1) / span.as_secs_f64(),
                    longest: second.2,
                });
                second = (now, 0, Duration::ZERO);
            }
        } else {
            failures += 1;
            report.skipped += 1;
        }

        if failures > MAX_FAILURES {
            return Err(format!("no frame after {MAX_FAILURES} attempts, last: {kind:?}").into());
        }
        match step {
            Step::Draw | Step::TryAgain => {}
            Step::WaitThenTryAgain => control.pause(Duration::from_millis(100)),
            Step::DrawThenReconfigure | Step::Reconfigure => {
                if let Some(surface) = &surface {
                    gpu.configure(surface, size, mode)?;
                }
            }
            Step::RecreateSurface => {
                // A window can carry only one swap chain, so the old one has to go first.
                surface = None;
                control.pause(Duration::from_millis(50));
                if control.is_stopped() {
                    break;
                }
                surface = Some(gpu.surface(window, size, mode)?);
                report.surface_recoveries += 1;
            }
            Step::RecreateDevice => {
                surface = None;
                control.pause(Duration::from_millis(50));
                if control.is_stopped() {
                    break;
                }
                gpu = Gpu::new(mode)?;
                surface = Some(gpu.surface(window, size, mode)?);
                report.device_recoveries += 1;
            }
        }
    }
    drop(surface);
    Ok(report)
}

/// Draws one frame off screen and returns it as BGRA rows, top first.
pub fn snapshot(size: (u32, u32), angle: f32, mode: SurfaceMode) -> Result<Vec<u8>, Error> {
    let gpu = Gpu::new(mode)?;
    let extent = wgpu::Extent3d {
        width: size.0,
        height: size.1,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("snapshot"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        texture_binding_view_dimension: None,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    gpu.draw(&texture, angle, background(mode));

    let row = size.0 * 4;
    let padded_row = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("snapshot"),
        size: u64::from(padded_row) * u64::from(size.1),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: None,
            },
        },
        extent,
    );
    gpu.queue.submit([encoder.finish()]);

    let (sender, receiver) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    gpu.device.poll(wgpu::PollType::wait_indefinitely())?;
    receiver.recv()??;
    let mapped = buffer.slice(..).get_mapped_range()?;
    Ok(mapped
        .chunks_exact(padded_row as usize)
        .flat_map(|padded| &padded[..row as usize])
        .copied()
        .collect())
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

    #[test]
    fn every_acquire_result_has_a_step() {
        assert_eq!(next_step(Acquired::Success, false), Step::Draw);
        assert_eq!(
            next_step(Acquired::Suboptimal, false),
            Step::DrawThenReconfigure
        );
        assert_eq!(next_step(Acquired::Timeout, false), Step::TryAgain);
        assert_eq!(next_step(Acquired::Occluded, false), Step::WaitThenTryAgain);
        assert_eq!(
            next_step(Acquired::Validation, false),
            Step::WaitThenTryAgain
        );
        assert_eq!(next_step(Acquired::Outdated, false), Step::Reconfigure);
        assert_eq!(next_step(Acquired::Lost, false), Step::RecreateSurface);
    }

    #[test]
    fn a_lost_device_outranks_the_surface_result() {
        for acquired in [Acquired::Success, Acquired::Lost, Acquired::Validation] {
            assert_eq!(next_step(acquired, true), Step::RecreateDevice);
        }
    }

    #[test]
    fn stopping_releases_a_held_renderer() {
        let control = Arc::new(Control::default());
        control.hold(true);
        let waiting = control.clone();
        let thread = std::thread::spawn(move || waiting.wait_until_drawable());
        control.stop();
        assert!(!thread.join().expect("waiting thread"));
    }
}
