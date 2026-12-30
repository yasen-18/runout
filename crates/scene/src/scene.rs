//! Draws the room. The full picture is worked out only when something in it changes and kept in
//! a texture; every frame copies that texture and draws the turning label over it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use glam::{DMat3, DVec2};
use runout_desktop::scene::{Next, Scene, Target};

use crate::Error;
use crate::geometry::{Area, Fit, Quad, longest_edge, quad_to_square, square_crop};
use crate::motion::{Art, Changes, Fade, Motion, RECENT, Words};
use crate::room::{MOST_LAYERS, Room};
use crate::state::{Handle, Picture};
use crate::text::{Style, Writer};

/// Cover, label, picture and the recent covers.
const PLANES: usize = 3 + RECENT;
/// The picture, the cover's two states and the stack's two states.
const ARTS: usize = 1 + 2 + 2 * RECENT;
const FIRST_ART_BINDING: u32 = 6;

/// Display-encoded colour of a sleeve or label without a picture: warm paper.
const PAPER: [u8; 4] = [242, 229, 208, 255];

/// Top of the text in room coordinates: on the desk in front of the turntable.
const TEXT_TOP: f64 = 0.835;
/// The same on the desk in front of the cover's stand.
const TEXT_TOP_AT_STAND: f64 = 0.765;
/// Share of the screen's height kept free below the text, for the taskbar.
const TEXT_BOTTOM_MARGIN: f64 = 0.045;

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    weights: [f32; MOST_LAYERS],
    bulb: [f32; 4],
    tone: [f32; 4],
    fade: [f32; 4],
    turn: [f32; 4],
    text: [f32; 4],
    planes: [[[f32; 4]; 3]; PLANES],
}

/// Milliseconds on the GPU.
#[derive(Clone, Copy, Debug)]
pub struct GpuTime {
    /// Redrawing the kept picture, if this frame did, and which part of the screen that was.
    pub composite: Option<(f64, f64)>,
    /// Copying it and drawing the label.
    pub frame: f64,
}

pub struct RoomScene {
    folder: PathBuf,
    handle: Handle,
    motion: Option<Motion>,
    gpu: Option<Gpu>,
    measure: bool,
}

impl RoomScene {
    /// `folder` holds the files made by `art/build.py`. Nothing is read before `prepare`.
    pub fn new(folder: PathBuf, handle: Handle) -> Self {
        Self {
            folder,
            handle,
            motion: None,
            gpu: None,
            measure: false,
        }
    }

    /// Time every frame on the GPU, if the device was made with `TIMESTAMP_QUERY`.
    /// Takes effect with the next `prepare`.
    pub fn measure(&mut self) {
        self.measure = true;
    }

    /// GPU time of the last frame. Waits for the GPU, so only for measuring.
    pub fn gpu_time(&self, target: &Target<'_>) -> Result<Option<GpuTime>, Error> {
        match &self.gpu {
            Some(gpu) => gpu.time(target),
            None => Ok(None),
        }
    }
}

impl Scene for RoomScene {
    fn prepare(&mut self, target: &Target<'_>) -> Result<(), String> {
        // Free the old textures before making new ones.
        self.gpu = None;
        let room = Room::open(&self.folder).map_err(|error| error.to_string())?;
        if self.motion.is_none() {
            self.motion = Some(Motion::new(&self.handle.get(), &room.lights));
        }
        let gpu = Gpu::new(target, &room, self.measure).map_err(|error| error.to_string())?;
        self.gpu = Some(gpu);
        Ok(())
    }

    fn draw(
        &mut self,
        target: &Target<'_>,
        view: &wgpu::TextureView,
        now: Instant,
    ) -> Result<Next, String> {
        let (Some(gpu), Some(motion)) = (&mut self.gpu, &mut self.motion) else {
            return Err("the room was drawn before it was prepared".into());
        };
        let changes = motion.step(&self.handle.get(), now);
        gpu.draw(target, view, motion, changes, now)
            .map_err(|error| error.to_string())?;
        Ok(next(changes))
    }
}

fn next(changes: Changes) -> Next {
    if changes.moving {
        Next::Vsync
    } else {
        Next::WhenWoken
    }
}

/// Where the text goes: centred under the record, or under the cover if a wide screen cuts off
/// the desk in front of the turntable.
fn text_place(fit: &Fit, room: &Room, style: &Style, screen: (u32, u32)) -> (u32, u32) {
    let (width, height) = (f64::from(screen.0), f64::from(screen.1));
    let lowest = height * (1.0 - TEXT_BOTTOM_MARGIN) - f64::from(style.height);
    let row = |top| fit.place(DVec2::new(0.0, top)).y;
    let (quad, top) = if row(TEXT_TOP) <= lowest {
        (&room.label, row(TEXT_TOP))
    } else {
        (&room.cover, row(TEXT_TOP_AT_STAND).min(lowest))
    };
    let middle = fit.place(quad.iter().sum::<DVec2>() / 4.0).x;
    let left = middle - f64::from(style.width) / 2.0;
    (
        left.clamp(0.0, (width - f64::from(style.width)).max(0.0)) as u32,
        top.max(0.0) as u32,
    )
}

struct Pipelines {
    room: wgpu::RenderPipeline,
    label: wgpu::RenderPipeline,
    copy: wgpu::RenderPipeline,
    text: wgpu::RenderPipeline,
    scale: wgpu::RenderPipeline,
}

struct Gpu {
    uniforms: Uniforms,
    uniform_buffer: wgpu::Buffer,
    pipelines: Pipelines,
    /// Everything the room's bind group needs besides the covers.
    layout: wgpu::BindGroupLayout,
    layers: wgpu::TextureView,
    masks: wgpu::TextureView,
    tone: wgpu::TextureView,
    tone_sampler: wgpu::Sampler,
    art_sampler: wgpu::Sampler,
    picture: wgpu::TextureView,
    paper: wgpu::TextureView,
    /// Covers now on the GPU, no larger than they appear.
    covers: Vec<(Arc<Picture>, wgpu::TextureView)>,
    cover_side: u32,
    /// `None` until the covers are known.
    bindings: Option<wgpu::BindGroup>,
    /// The covers in `bindings`, in that order.
    bound: Vec<Art>,

    writer: Writer,
    style: Style,
    words: [Words; 2],
    words_texture: wgpu::Texture,
    words_bindings: wgpu::BindGroup,

    finished: wgpu::TextureView,
    finished_bindings: wgpu::BindGroup,
    /// The kept picture has never been drawn.
    empty: bool,

    screen: Area,
    cover_area: Option<Area>,
    stack_area: Option<Area>,
    label_area: Option<Area>,
    text_area: Option<Area>,
    timer: Option<Timer>,
}

impl Gpu {
    fn new(target: &Target<'_>, room: &Room, measure: bool) -> Result<Self, Error> {
        let Target {
            device,
            queue,
            size,
            ..
        } = *target;
        let fit = Fit::cover(room.size, size);

        let layers = texture(
            device,
            "lights",
            (size.0, size.1, room.lights.len() as u32),
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::Rgb9e5Ufloat,
        );
        room.read_layers(size, |layer, pixels| {
            write_layer(queue, &layers, layer, size, bytemuck::cast_slice(pixels));
            free_upload_memory(target);
        })?;
        let masks = texture(
            device,
            "masks",
            (size.0, size.1, 1),
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::Rgba8Unorm,
        );
        write_layer(queue, &masks, 0, size, &room.read_masks(size)?);
        free_upload_memory(target);
        let tone_size = room.tone.size;
        let tone = texture(
            device,
            "tone curve",
            (tone_size, tone_size, tone_size),
            wgpu::TextureDimension::D3,
            wgpu::TextureFormat::Rgba8Unorm,
        );
        queue.write_texture(
            tone.as_image_copy(),
            &room.tone.table,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(tone_size * 4),
                rows_per_image: Some(tone_size),
            },
            tone.size(),
        );
        let paper = texture(
            device,
            "paper",
            (1, 1, 1),
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        write_layer(queue, &paper, 0, (1, 1), &PAPER);
        let finished = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("finished picture"),
            size: extent(size.0, size.1, 1),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: target.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let finished = finished.create_view(&Default::default());

        let layout = room_layout(device);
        let pipelines = Pipelines::new(device, target.format, &layout);
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("room"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let finished_bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("copy"),
            layout: &pipelines.copy.get_bind_group_layout(0),
            entries: &[view_entry(0, &finished)],
        });

        let on_screen = |quad: &Quad| fit.place_quad(quad);
        let around = |points: &[DVec2]| Area::around(points.iter().copied(), 2.0, size);
        let (cover, label) = (on_screen(&room.cover), on_screen(&room.label));
        let picture = on_screen(&room.picture);
        let recent = room.recent.map(|quad| on_screen(&quad));

        let style = Style::for_screen(size);
        let (text_x, text_y) = text_place(&fit, room, &style, size);
        let words_texture = texture(
            device,
            "words",
            (style.width, style.height, 2),
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::R8Unorm,
        );
        let words_bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("words"),
            layout: &pipelines.text.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                view_entry(1, &array_view(&words_texture)),
            ],
        });

        let mut planes = [[[0.0; 4]; 3]; PLANES];
        for (plane, quad) in planes
            .iter_mut()
            .zip([cover, label, picture].iter().chain(&recent))
        {
            let matrix = quad_to_square(quad).ok_or("scene.json has a quad without area")?;
            *plane = uniform_matrix(&matrix);
        }
        let bulb = fit.place(room.bulb);
        let bulb_radius = room.bulb_radius * f64::from(room.size.1) * fit.scale;
        let uniforms = Uniforms {
            bulb: [
                bulb.x as f32,
                bulb.y as f32,
                bulb_radius.max(1.0) as f32,
                1.0,
            ],
            tone: [
                room.exposure.exp2() as f32,
                room.tone.range.0,
                room.tone.range.1,
                tone_size as f32,
            ],
            turn: [1.0, 0.0, room.lights.len() as f32, 0.0],
            text: [text_x, text_y, style.width, style.height].map(|value| value as f32),
            planes,
            ..Default::default()
        };

        let art_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("covers"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            // Label and stack lie almost flat to the eye.
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let tone_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tone curve"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let largest_cover = recent
            .iter()
            .chain([&cover])
            .map(longest_edge)
            .fold(0.0, f64::max);
        let paper = paper.create_view(&Default::default());
        let mut gpu = Self {
            uniforms,
            uniform_buffer,
            pipelines,
            layout,
            layers: array_view(&layers),
            masks: masks.create_view(&Default::default()),
            tone: tone.create_view(&Default::default()),
            tone_sampler,
            art_sampler,
            picture: paper.clone(),
            paper,
            covers: Vec::new(),
            cover_side: (largest_cover.ceil() as u32)
                .next_multiple_of(64)
                .clamp(64, 1024),
            bindings: None,
            bound: Vec::new(),
            writer: Writer::new()?,
            style,
            words: Default::default(),
            words_texture,
            words_bindings,
            finished,
            finished_bindings,
            empty: true,
            screen: Area::full(size),
            cover_area: around(&cover),
            stack_area: around(recent.as_flattened()),
            label_area: around(&label),
            // Exact, because the text texture has nothing beyond it.
            text_area: Area {
                x: text_x,
                y: text_y,
                width: style.width,
                height: style.height,
            }
            .overlap(&Area::full(size)),
            timer: measure.then(|| Timer::new(device)).flatten(),
        };
        if let Some(painting) = crate::painting::dusk() {
            gpu.picture = gpu.upload(
                target,
                &painting,
                painting.size(),
                (DVec2::ZERO, DVec2::ONE),
            );
        }
        Ok(gpu)
    }

    fn draw(
        &mut self,
        target: &Target<'_>,
        view: &wgpu::TextureView,
        motion: &Motion,
        changes: Changes,
        now: Instant,
    ) -> Result<(), Error> {
        if changes.cover || changes.stack || self.bindings.is_none() {
            self.bind_covers(target, motion);
        }
        let words = self.update_words(target, motion, now)?;

        for (weight, new) in self.uniforms.weights.iter_mut().zip(motion.weights()) {
            *weight = *new;
        }
        self.uniforms.bulb[3] = motion.lamp();
        let angle = motion.turn.angle();
        self.uniforms.turn[0] = angle.cos() as f32;
        self.uniforms.turn[1] = angle.sin() as f32;
        self.uniforms.fade = [
            motion.cover.amount(now),
            motion.stack.amount(now),
            words,
            0.0,
        ];
        target
            .queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&self.uniforms));

        let mut parts = Vec::new();
        if self.empty || changes.light {
            parts.push(self.screen);
        } else {
            for (changed, area) in [
                (changes.cover, self.cover_area),
                (changes.stack, self.stack_area),
                (changes.words, self.text_area),
            ] {
                parts.extend(area.filter(|_| changed));
            }
        }

        let mut encoder = target.device.create_command_encoder(&Default::default());
        if !parts.is_empty() {
            self.composite(&mut encoder, &parts);
            self.empty = false;
        }
        self.present(&mut encoder, view);
        if let Some(timer) = &mut self.timer {
            let pixels = |area: &Area| f64::from(area.width) * f64::from(area.height);
            timer.composited = (!parts.is_empty())
                .then(|| parts.iter().map(pixels).sum::<f64>() / pixels(&self.screen));
            timer.resolve(&mut encoder);
        }
        target.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Redraws parts of the kept picture, text included.
    fn composite(&self, encoder: &mut wgpu::CommandEncoder, parts: &[Area]) {
        let timer = self.timer.as_ref();
        let mut pass = begin(
            encoder,
            "room",
            &self.finished,
            wgpu::LoadOp::Load,
            timer.map(|t| t.writes(0)),
        );
        for part in parts {
            pass.set_scissor_rect(part.x, part.y, part.width, part.height);
            pass.set_pipeline(&self.pipelines.room);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.draw(0..3, 0..1);
            if let Some(text) = self.text_area.and_then(|text| text.overlap(part)) {
                pass.set_scissor_rect(text.x, text.y, text.width, text.height);
                pass.set_pipeline(&self.pipelines.text);
                pass.set_bind_group(0, &self.words_bindings, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }

    fn present(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let timer = self.timer.as_ref();
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        let mut pass = begin(encoder, "frame", view, clear, timer.map(|t| t.writes(2)));
        pass.set_pipeline(&self.pipelines.copy);
        pass.set_bind_group(0, &self.finished_bindings, &[]);
        pass.draw(0..3, 0..1);
        if let Some(area) = self.label_area {
            pass.set_scissor_rect(area.x, area.y, area.width, area.height);
            pass.set_pipeline(&self.pipelines.label);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Makes sure the words on show are in the texture. Returns the share of layer 1 to show.
    fn update_words(
        &mut self,
        target: &Target<'_>,
        motion: &Motion,
        now: Instant,
    ) -> Result<f32, Error> {
        let Fade { from, to, .. } = &motion.words;
        // After a fade the new words are already in the other layer, so they only swap roles.
        let old = usize::from(self.words[0] != *from && self.words[1] == *from);
        self.write_words(target, old, from)?;
        if from != to {
            self.write_words(target, 1 - old, to)?;
        }
        let amount = motion.words.amount(now);
        Ok(if old == 0 { amount } else { 1.0 - amount })
    }

    fn write_words(
        &mut self,
        target: &Target<'_>,
        layer: usize,
        words: &Words,
    ) -> Result<(), Error> {
        // The texture starts out cleared, which matches empty words.
        if self.words[layer] != *words {
            let pixels = self.writer.rasterise(words, &self.style)?;
            let size = (self.style.width, self.style.height);
            write_layer(
                target.queue,
                &self.words_texture,
                layer as u32,
                size,
                &pixels,
            );
            self.words[layer] = words.clone();
        }
        Ok(())
    }

    /// Uploads covers not seen before, drops those no longer shown and binds the rest.
    fn bind_covers(&mut self, target: &Target<'_>, motion: &Motion) {
        let shown: Vec<Art> = [&motion.cover.from, &motion.cover.to]
            .into_iter()
            .chain(&motion.stack.from)
            .chain(&motion.stack.to)
            .cloned()
            .collect();
        if self.bindings.is_some() && self.bound == shown {
            return;
        }
        self.covers.retain(|(cover, _)| {
            shown
                .iter()
                .any(|art| art.0.as_ref().is_some_and(|art| Arc::ptr_eq(art, cover)))
        });
        let limit = target.device.limits().max_texture_dimension_2d;
        let mut views = vec![self.picture.clone()];
        for art in &shown {
            let Some(picture) = &art.0 else {
                views.push(self.paper.clone());
                continue;
            };
            if let Some((_, view)) = self
                .covers
                .iter()
                .find(|(cover, _)| Arc::ptr_eq(cover, picture))
            {
                views.push(view.clone());
                continue;
            }
            let (width, height) = picture.size();
            if width.max(height) > limit {
                views.push(self.paper.clone());
                continue;
            }
            let side = width.min(height).min(self.cover_side);
            let view = self.upload(target, picture, (side, side), square_crop(width, height));
            if self.empty {
                // The first frame may bring six covers at once and can afford to wait.
                free_upload_memory(target);
            }
            self.covers.push((picture.clone(), view.clone()));
            views.push(view);
        }
        debug_assert_eq!(views.len(), ARTS);

        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: self.uniform_buffer.as_entire_binding(),
            },
            view_entry(1, &self.layers),
            view_entry(2, &self.masks),
            view_entry(3, &self.tone),
            sampler_entry(4, &self.tone_sampler),
            sampler_entry(5, &self.art_sampler),
        ];
        entries.extend(
            (FIRST_ART_BINDING..)
                .zip(&views)
                .map(|(i, view)| view_entry(i, view)),
        );
        self.bindings = Some(target.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("room"),
            layout: &self.layout,
            entries: &entries,
        }));
        self.bound = shown;
    }

    /// Puts part of a picture on the GPU at the wanted size, with mip levels.
    fn upload(
        &self,
        target: &Target<'_>,
        picture: &Picture,
        size: (u32, u32),
        part: (DVec2, DVec2),
    ) -> wgpu::TextureView {
        let Target { device, queue, .. } = *target;
        let full = picture.size();
        let original = mipped(device, "cover original", full);
        write_layer(queue, &original, 0, full, picture.pixels());
        let mut encoder = device.create_command_encoder(&Default::default());
        self.fill_mips(device, &mut encoder, &original);
        let whole = (DVec2::ZERO, DVec2::ONE);
        let result = if size == full && part == whole {
            original
        } else {
            // Shrinking from the original's mip levels avoids shimmer.
            let result = mipped(device, "cover", size);
            let source = original.create_view(&Default::default());
            self.scale(device, &mut encoder, &source, &level(&result, 0), part);
            self.fill_mips(device, &mut encoder, &result);
            result
        };
        queue.submit([encoder.finish()]);
        result.create_view(&Default::default())
    }

    fn fill_mips(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) {
        for i in 1..texture.mip_level_count() {
            let (from, to) = (level(texture, i - 1), level(texture, i));
            self.scale(device, encoder, &from, &to, (DVec2::ZERO, DVec2::ONE));
        }
    }

    fn scale(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        from: &wgpu::TextureView,
        to: &wgpu::TextureView,
        (offset, size): (DVec2, DVec2),
    ) {
        let values = [offset.x, offset.y, size.x, size.y].map(|value| value as f32);
        let part = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("part"),
            size: size_of_val(&values) as u64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        if let Ok(mut mapped) = part.get_mapped_range_mut(..) {
            mapped.copy_from_slice(bytemuck::cast_slice(&values));
        }
        part.unmap();
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scale"),
            layout: &self.pipelines.scale.get_bind_group_layout(0),
            entries: &[
                view_entry(0, from),
                sampler_entry(1, &self.art_sampler),
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: part.as_entire_binding(),
                },
            ],
        });
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        let mut pass = begin(encoder, "scale", to, clear, None);
        pass.set_pipeline(&self.pipelines.scale);
        pass.set_bind_group(0, &bindings, &[]);
        pass.draw(0..3, 0..1);
    }

    fn time(&self, target: &Target<'_>) -> Result<Option<GpuTime>, Error> {
        let Some(timer) = &self.timer else {
            return Ok(None);
        };
        let bytes = crate::offscreen::read_buffer(target.device, &timer.readable)?;
        let ticks: Vec<u64> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|tick| u64::from_le_bytes(*tick))
            .collect();
        let period = f64::from(target.queue.get_timestamp_period()) / 1e6;
        let span = |from: usize| ticks[from + 1].saturating_sub(ticks[from]) as f64 * period;
        Ok(Some(GpuTime {
            composite: timer.composited.map(|share| (span(0), share)),
            frame: span(2),
        }))
    }
}

impl Pipelines {
    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        room: &wgpu::BindGroupLayout,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("room.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("room"),
            bind_group_layouts: &[Some(room)],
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
        let covers = wgpu::TextureFormat::Rgba8UnormSrgb;
        let over = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        Self {
            room: make("vertex", "fragment_room", Some(&layout), format, None),
            label: make("vertex", "fragment_label", Some(&layout), format, None),
            copy: make("vertex", "fragment_copy", None, format, None),
            text: make("vertex", "fragment_text", None, format, over),
            scale: make("vertex_scale", "fragment_scale", None, covers, None),
        }
    }
}

/// Shared by the room and label pipelines, so written out instead of derived from one of them.
fn room_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    };
    let picture = |view_dimension| wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Float { filterable: true },
        view_dimension,
        multisampled: false,
    };
    let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
    let uniform = wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let fragment = wgpu::ShaderStages::FRAGMENT;
    let mut entries = vec![
        entry(0, fragment, uniform),
        entry(1, fragment, picture(wgpu::TextureViewDimension::D2Array)),
        entry(2, fragment, picture(wgpu::TextureViewDimension::D2)),
        entry(3, fragment, picture(wgpu::TextureViewDimension::D3)),
        entry(4, fragment, sampler),
        entry(5, fragment, sampler),
    ];
    entries.extend(
        (FIRST_ART_BINDING..)
            .take(ARTS)
            .map(|i| entry(i, fragment, picture(wgpu::TextureViewDimension::D2))),
    );
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("room"),
        entries: &entries,
    })
}

/// Two timestamps around each of the two passes.
struct Timer {
    queries: wgpu::QuerySet,
    resolved: wgpu::Buffer,
    readable: wgpu::Buffer,
    /// Share of the screen redrawn by the last frame, if any.
    composited: Option<f64>,
}

impl Timer {
    fn new(device: &wgpu::Device) -> Option<Self> {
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

    fn writes(&self, first: u32) -> wgpu::RenderPassTimestampWrites<'_> {
        wgpu::RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(first),
            end_of_pass_write_index: Some(first + 1),
        }
    }

    fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        // Queries of a pass that was skipped must not be read.
        let first = if self.composited.is_some() { 0 } else { 2 };
        // A resolve has to start at a multiple of 256 bytes, so the frame's times go first when
        // they are alone and are moved into place by the copy.
        encoder.resolve_query_set(&self.queries, first..4, &self.resolved, 0);
        let start = u64::from(first) * 8;
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &self.readable, start, 32 - start);
    }
}

fn begin<'a>(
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

fn extent(width: u32, height: u32, depth_or_array_layers: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers,
    }
}

fn texture(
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

/// A picture with all its mip levels, still empty.
fn mipped(device: &wgpu::Device, label: &str, size: (u32, u32)) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent(size.0, size.1, 1),
        mip_level_count: size.0.max(size.1).ilog2() + 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        texture_binding_view_dimension: None,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

fn level(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

fn array_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// Fills one layer; `pixels` holds exactly `size` of them.
fn write_layer(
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
fn free_upload_memory(target: &Target<'_>) {
    target.queue.submit([]);
    // An error here means a lost device, which the caller notices by itself.
    let _ = target.device.poll(wgpu::PollType::wait_indefinitely());
}

fn view_entry(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

fn sampler_entry(binding: u32, sampler: &wgpu::Sampler) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::Sampler(sampler),
    }
}

/// Columns padded to four values, as WGSL lays out `mat3x3f`.
fn uniform_matrix(matrix: &DMat3) -> [[f32; 4]; 3] {
    matrix
        .to_cols_array_2d()
        .map(|[x, y, z]| [x as f32, y as f32, z as f32, 0.0])
}

#[cfg(test)]
mod tests;
