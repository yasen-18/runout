//! Runs a scene with wgpu on its own thread and brings its frames to the screen.

use std::cell::Cell;
use std::num::NonZeroIsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};

use crate::control::Control;
use crate::scene::{Next, Scene, Target};
use crate::tree::WindowId;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Display-space colour format. An sRGB format would encode after premultiplying, which the
/// desktop compositor does not expect.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// Textures, buffers and the like bound at any one time, over all bind groups. wgpu reserves
/// memory for every one of them at the start: its default of a million costs about 95 MB.
const MAX_BINDINGS: u32 = 10_000;

/// wgpu asks for memory in blocks of this size, growing as needed. Starting small saves about
/// 5 MB over `MemoryHints::MemoryUsage`; bigger resources get memory of their own either way. With
/// a larger limit, blocks that are only partly used stay behind after a change of room.
const MEMORY_BLOCKS: std::ops::Range<u64> = 1024 * 1024..8 * 1024 * 1024;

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

/// Held while a device is opened, prepared or closed. The graphics driver on the development PC
/// (AMD 32.0.21030.11004) crashes or hangs when several threads do that at once, which a second
/// monitor would cause.
static DEVICE_CHANGES: Mutex<()> = Mutex::new(());

/// Anything else in this process that opens its own device should hold this meanwhile.
pub fn lock_device_changes() -> MutexGuard<'static, ()> {
    DEVICE_CHANGES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Runs a closure at the end of a scope, however the scope is left.
struct AtEnd<F: FnMut()>(F);

impl<F: FnMut()> Drop for AtEnd<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// Errors wgpu reports to a callback instead of returning them.
#[derive(Clone, Default)]
struct GpuErrors(Arc<Mutex<(u32, String)>>);

impl GpuErrors {
    fn record(&self, error: &wgpu::Error) {
        let mut seen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *seen = (seen.0 + 1, error.to_string());
    }

    fn count(&self) -> u32 {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    /// Fails if there were errors after `count` was taken.
    fn check_since(&self, count: u32) -> Result<(), String> {
        let seen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.0 == count {
            Ok(())
        } else {
            Err(format!("gpu error: {}", seen.1))
        }
    }
}

/// The device. Rebuilt from scratch if it is lost.
struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    device_lost: Arc<AtomicBool>,
    errors: GpuErrors,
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
                memory_hints: wgpu::MemoryHints::Manual {
                    suballocated_device_memory_block_size: MEMORY_BLOCKS,
                },
                required_limits: wgpu::Limits {
                    max_non_sampler_bindings: MAX_BINDINGS,
                    ..Default::default()
                },
                ..Default::default()
            }))?;

        let device_lost = Arc::new(AtomicBool::new(false));
        let lost_flag = device_lost.clone();
        device.set_device_lost_callback(move |_, _| lost_flag.store(true, Ordering::Release));

        // The default handler panics; a window vanishing mid-frame must not do that.
        let errors = GpuErrors::default();
        let recorder = errors.clone();
        device.on_uncaptured_error(Arc::new(move |error| recorder.record(&error)));

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            device_lost,
            errors,
        })
    }

    fn is_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire)
    }

    fn target(&self, size: (u32, u32)) -> Target<'_> {
        Target {
            device: &self.device,
            queue: &self.queue,
            format: FORMAT,
            size,
        }
    }

    fn prepare(&self, scene: &mut dyn Scene, size: (u32, u32)) -> Result<(), String> {
        let errors = self.errors.count();
        scene.prepare(&self.target(size))?;
        self.errors.check_since(errors)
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
        let errors = self.errors.count();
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
        // Using a surface that failed to configure panics inside wgpu.
        Ok(self.errors.check_since(errors)?)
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

/// A frame that never arrives is retried this often, so that a sleeping scene is not left blank.
const RETRY: Duration = Duration::from_millis(100);

/// Runs `scene` until `control` says stop. Returns an error if drawing cannot continue.
pub fn run(
    window: WindowId,
    size: (u32, u32),
    mode: SurfaceMode,
    control: &Control,
    scene: Box<dyn Scene>,
    mut on_second: impl FnMut(FrameStats),
) -> Result<Report, Error> {
    // Locals are dropped last to first. So on every way out `_closing` takes the lock, then the
    // surface, device and scene go, and `closed` gives the lock back.
    let closed = Cell::new(None);
    let opening = lock_device_changes();
    let mut scene = scene;
    let mut gpu = Gpu::new(mode)?;
    let mut surface = Some(gpu.surface(window, size, mode)?);
    gpu.prepare(&mut *scene, size)?;
    let _closing = AtEnd(|| closed.set(Some(lock_device_changes())));
    drop(opening);

    let mut report = Report::default();
    let mut failures = 0;
    let mut next = Next::Vsync;
    let mut timing = Timing::new(Instant::now());

    loop {
        let waiting_since = Instant::now();
        if !control.wait_until_due(next) {
            break;
        }
        if waiting_since.elapsed() > Duration::from_millis(500) {
            // Keep the pause out of the statistics.
            timing = Timing::new(Instant::now());
        }
        if control.take_lose_device() {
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

        // Until a frame has reached the screen, keep trying, whatever the scene asked for.
        next = Next::Vsync;
        if let (Step::Draw | Step::DrawThenReconfigure, Some(frame)) = (step, frame) {
            let now = Instant::now();
            let errors = gpu.errors.count();
            let view = frame.texture.create_view(&Default::default());
            let wanted = scene.draw(&gpu.target(size), &view, now)?;
            gpu.queue.present(frame);
            match gpu.errors.check_since(errors) {
                Ok(()) => {
                    failures = 0;
                    report.frames += 1;
                    control.count_frame(now);
                    if step == Step::Draw {
                        next = wanted;
                    }
                }
                Err(error) => {
                    failures += 1;
                    if failures > MAX_FAILURES {
                        return Err(error.into());
                    }
                    next = Next::At(now + RETRY);
                }
            }
            if let Some(stats) = timing.frame(now) {
                on_second(stats);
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
            Step::WaitThenTryAgain => control.pause(RETRY),
            Step::DrawThenReconfigure | Step::Reconfigure => {
                if let Some(surface) = &surface {
                    gpu.configure(surface, size, mode)?;
                }
            }
            Step::RecreateSurface => {
                // A window can carry only one swap chain, so the old one has to go first.
                let changing = lock_device_changes();
                drop(surface.take());
                drop(changing);
                control.pause(Duration::from_millis(50));
                if control.is_stopped() {
                    break;
                }
                let _changing = lock_device_changes();
                surface = Some(gpu.surface(window, size, mode)?);
                report.surface_recoveries += 1;
            }
            Step::RecreateDevice => {
                let changing = lock_device_changes();
                drop(surface.take());
                drop(changing);
                control.pause(Duration::from_millis(50));
                if control.is_stopped() {
                    break;
                }
                let _changing = lock_device_changes();
                gpu = Gpu::new(mode)?;
                surface = Some(gpu.surface(window, size, mode)?);
                gpu.prepare(&mut *scene, size)?;
                report.device_recoveries += 1;
            }
        }
    }
    Ok(report)
}

/// Collects frame times into one `FrameStats` a second.
struct Timing {
    since: Instant,
    previous: Instant,
    frames: u32,
    longest: Duration,
}

impl Timing {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            previous: now,
            frames: 0,
            longest: Duration::ZERO,
        }
    }

    fn frame(&mut self, now: Instant) -> Option<FrameStats> {
        self.frames += 1;
        self.longest = self.longest.max(now - self.previous);
        self.previous = now;
        let span = now - self.since;
        if span < Duration::from_secs(1) {
            return None;
        }
        let stats = FrameStats {
            fps: f64::from(self.frames) / span.as_secs_f64(),
            longest: self.longest,
        };
        *self = Self::new(now);
        Some(stats)
    }
}

/// Draws one frame of a scene off screen and returns it as BGRA rows, top first.
pub fn snapshot(scene: &mut dyn Scene, size: (u32, u32), now: Instant) -> Result<Vec<u8>, Error> {
    let _open = lock_device_changes();
    let gpu = Gpu::new(SurfaceMode::Visual)?;
    gpu.prepare(scene, size)?;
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
    let errors = gpu.errors.count();
    let view = texture.create_view(&Default::default());
    scene.draw(&gpu.target(size), &view, now)?;
    gpu.errors.check_since(errors)?;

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
}
