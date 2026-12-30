//! One room on the GPU. Its full picture is worked out only when something in it changes and kept
//! in a texture; every frame copies that texture and draws the turning label over it.

use std::time::Instant;

use glam::DVec2;
use runout_desktop::scene::Target;

use super::covers::{Covers, mipped, write_levels};
use super::gpu::{
    ARTS, FIRST_ART_BINDING, Pipelines, Timer, array_view, begin, extent, room_layout,
    sampler_entry, texture, uniform_matrix, view_entry, write_layer,
};
use crate::Error;
use crate::geometry::{Area, Fit, Quad, longest_edge, quad_to_square};
use crate::layout::{text_colour, text_place};
use crate::loader::Piece;
use crate::motion::{Art, Changes, Drift, Fade, Motion, RECENT, Words};
use crate::room::{MOST_LAYERS, Room};
use crate::state::Look;
use crate::text::{Style, Writer, with_edge};

/// Cover, label, picture and the recent covers.
const PLANES: usize = 3 + RECENT;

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
    stand: [f32; 4],
    ink: [f32; 4],
}

/// What all rooms on one device share.
pub struct Kit {
    pub pipelines: Pipelines,
    layout: wgpu::BindGroupLayout,
    tone_sampler: wgpu::Sampler,
    art_sampler: wgpu::Sampler,
    pub covers: Covers,
    writer: Writer,
    pub timer: Option<Timer>,
}

impl Kit {
    pub fn new(target: &Target<'_>, measure: bool) -> Result<Self, Error> {
        let device = target.device;
        let layout = room_layout(device);
        Ok(Self {
            pipelines: Pipelines::new(device, target.format, &layout),
            layout,
            tone_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("tone curve"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            art_sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("covers"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                // Label and stack lie almost flat to the eye.
                anisotropy_clamp: 8,
                ..Default::default()
            }),
            covers: Covers::new(target),
            writer: Writer::new()?,
            timer: measure.then(|| Timer::new(device)).flatten(),
        })
    }
}

pub struct LiveRoom {
    pub look: Look,
    drift: Drift,
    uniforms: Uniforms,
    uniform_buffer: wgpu::Buffer,
    layers: wgpu::Texture,
    masks: wgpu::Texture,
    tone: wgpu::TextureView,
    /// Paper until the loader brings one.
    picture: wgpu::TextureView,
    /// Longest side of a cover's texture.
    pub cover_side: u32,
    /// `None` until the covers are known.
    bindings: Option<wgpu::BindGroup>,
    /// The covers in `bindings`, in that order.
    bound: Vec<Art>,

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
}

impl LiveRoom {
    /// The room without its big pictures, which `add` fills in.
    pub fn new(
        target: &Target<'_>,
        kit: &Kit,
        look: Look,
        room: &Room,
        fit: &Fit,
        light_clock: f64,
    ) -> Result<Self, Error> {
        let Target {
            device,
            queue,
            size,
            ..
        } = *target;
        let layers = texture(
            device,
            "lights",
            (size.0, size.1, room.lights.len() as u32),
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::Rgb9e5Ufloat,
        );
        let masks = texture(
            device,
            "masks",
            (size.0, size.1, if look.background { 1 } else { 2 }),
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::Rgba8Unorm,
        );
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
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("room"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let finished_bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("copy"),
            layout: &kit.pipelines.copy.get_bind_group_layout(0),
            entries: &[view_entry(0, &finished)],
        });

        let style = if look.background {
            Style::for_screen(size)
        } else {
            Style::over_wallpaper(size)
        };
        let words_format = if style.margin == 0 {
            wgpu::TextureFormat::R8Unorm
        } else {
            wgpu::TextureFormat::Rg8Unorm
        };
        let words_texture = texture(
            device,
            "words",
            (style.width, style.height, 2),
            wgpu::TextureDimension::D2,
            words_format,
        );
        let words_bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("words"),
            layout: &kit.pipelines.text.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                view_entry(1, &array_view(&words_texture)),
            ],
        });

        let on_screen = |quad: Option<Quad>| quad.map(|quad| fit.place_quad(&quad));
        let around = |points: &[DVec2]| Area::around(points.iter().copied(), 2.0, size);
        let (cover, label) = (on_screen(room.cover), on_screen(room.label));
        let recent = room.recent.map(on_screen);
        let mut planes = [[[0.0; 4]; 3]; PLANES];
        for (plane, quad) in planes.iter_mut().zip(
            [cover, label, on_screen(room.picture)]
                .iter()
                .chain(&recent),
        ) {
            if let Some(quad) = quad {
                let matrix = quad_to_square(quad).ok_or("scene.json has a quad without area")?;
                *plane = uniform_matrix(&matrix);
            }
        }
        let (text_x, text_y) = text_place(fit, room, &style, size);
        let uniforms = Uniforms {
            // Without a bulb its weight stays 0.
            bulb: room.bulb.as_ref().map_or([0.0, 0.0, 1.0, 0.0], |bulb| {
                let centre = fit.place(bulb.centre);
                let radius = bulb.radius * f64::from(room.size.1) * fit.scale;
                let radius = radius.max(1.0) as f32;
                [centre.x as f32, centre.y as f32, radius, 1.0]
            }),
            tone: [
                room.exposure.exp2() as f32,
                room.tone.range.0,
                room.tone.range.1,
                tone_size as f32,
            ],
            turn: [1.0, 0.0, room.lights.len() as f32, 0.0],
            text: [text_x, text_y, style.width, style.height].map(|value| value as f32),
            planes,
            stand: {
                let [red, green, blue] = room.stand_light.unwrap_or([1.0; 3]);
                let cut_out = if look.background { 0.0 } else { 1.0 };
                [red, green, blue, cut_out]
            },
            ink: text_colour(&look),
            ..Default::default()
        };
        let largest_cover = recent
            .iter()
            .chain([&cover, &label])
            .flatten()
            .map(longest_edge)
            .fold(0.0, f64::max);
        let stack: Vec<DVec2> = recent.iter().flatten().flatten().copied().collect();

        Ok(Self {
            drift: Drift::new(&room.lights, light_clock),
            look,
            uniforms,
            uniform_buffer,
            layers,
            masks,
            tone: tone.create_view(&Default::default()),
            picture: kit.covers.paper.clone(),
            cover_side: (largest_cover.ceil() as u32)
                .next_multiple_of(64)
                .clamp(64, 1024),
            bindings: None,
            bound: Vec::new(),
            style,
            words: Default::default(),
            words_texture,
            words_bindings,
            finished,
            finished_bindings,
            empty: true,
            screen: Area::full(size),
            cover_area: cover.and_then(|quad| around(&quad)),
            stack_area: around(&stack),
            label_area: label.and_then(|quad| around(&quad)),
            // Exact, because the text texture has nothing beyond it.
            text_area: Area {
                x: text_x,
                y: text_y,
                width: style.width,
                height: style.height,
            }
            .overlap(&Area::full(size)),
        })
    }

    /// Puts one of the loader's pictures on the GPU.
    pub fn add(&mut self, target: &Target<'_>, piece: &Piece) {
        let queue = target.queue;
        match piece {
            Piece::Light(layer, pixels) => {
                let bytes = bytemuck::cast_slice(pixels);
                write_layer(queue, &self.layers, *layer, target.size, bytes);
            }
            Piece::Masks(pixels) => write_layer(queue, &self.masks, 0, target.size, pixels),
            Piece::Cutout(pixels) => write_layer(queue, &self.masks, 1, target.size, pixels),
            Piece::Picture(size, levels) => {
                let texture = mipped(target.device, *size);
                write_levels(queue, &texture, levels);
                self.picture = texture.create_view(&Default::default());
            }
            Piece::Room(..) | Piece::Done | Piece::Failed(_) => {}
        }
    }

    /// Binds the covers to show, after uploading at most `most` of them. False if some are missing.
    pub fn bind_covers(
        &mut self,
        target: &Target<'_>,
        kit: &mut Kit,
        shown: &[Art],
        most: usize,
    ) -> bool {
        if self.bindings.is_some() && self.bound == shown {
            return true;
        }
        let mut uploads = 0;
        let mut views = vec![self.picture.clone()];
        for art in shown {
            let view = loop {
                if let Some(view) = kit.covers.find(target, art, self.cover_side) {
                    break view;
                }
                if uploads == most {
                    return false;
                }
                uploads += 1;
                kit.covers.upload(target, art, self.cover_side);
            };
            views.push(view);
        }
        debug_assert_eq!(views.len(), ARTS);

        let layers = array_view(&self.layers);
        let masks = array_view(&self.masks);
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: self.uniform_buffer.as_entire_binding(),
            },
            view_entry(1, &layers),
            view_entry(2, &masks),
            view_entry(3, &self.tone),
            sampler_entry(4, &kit.tone_sampler),
            sampler_entry(5, &kit.art_sampler),
        ];
        entries.extend(
            (FIRST_ART_BINDING..)
                .zip(&views)
                .map(|(i, view)| view_entry(i, view)),
        );
        self.bindings = Some(target.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("room"),
            layout: &kit.layout,
            entries: &entries,
        }));
        self.bound = shown.to_vec();
        true
    }

    /// Brings the kept picture up to date. A room fading in is laid over the other one as a whole,
    /// so `fading_in` draws the turning label into the kept picture too.
    /// Returns the share of the screen that was drawn, if any.
    pub fn refresh(
        &mut self,
        target: &Target<'_>,
        kit: &Kit,
        encoder: &mut wgpu::CommandEncoder,
        (motion, changes, now): (&Motion, Changes, Instant),
        fading_in: bool,
    ) -> Result<Option<f64>, Error> {
        let light = self.drift.refresh(motion.light_clock(), now);
        let words = self.update_words(target, &kit.writer, motion, now)?;
        for (weight, new) in self.uniforms.weights.iter_mut().zip(self.drift.weights()) {
            *weight = *new;
        }
        if self.uniforms.bulb[3] > 0.0 {
            self.uniforms.bulb[3] = self.drift.lamp();
        }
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
        if self.empty || light {
            parts.push(self.screen);
        } else {
            for (changed, area) in [
                (changes.cover, self.cover_area),
                (changes.stack, self.stack_area),
                (changes.words, self.text_area),
                (fading_in, self.label_area),
            ] {
                parts.extend(area.filter(|_| changed));
            }
        }
        if parts.is_empty() {
            return Ok(None);
        }
        // The timer has room for one of these a frame.
        let timer = kit.timer.as_ref().filter(|_| !fading_in);
        self.composite(kit, timer, encoder, &parts);
        self.empty = false;
        let pixels = |area: &Area| f64::from(area.width) * f64::from(area.height);
        Ok(Some(
            parts.iter().map(pixels).sum::<f64>() / pixels(&self.screen),
        ))
    }

    /// Redraws parts of the kept picture, text included.
    fn composite(
        &self,
        kit: &Kit,
        timer: Option<&Timer>,
        encoder: &mut wgpu::CommandEncoder,
        parts: &[Area],
    ) {
        let mut pass = begin(
            encoder,
            "room",
            &self.finished,
            wgpu::LoadOp::Load,
            timer.map(|timer| timer.writes(0)),
        );
        for part in parts {
            pass.set_scissor_rect(part.x, part.y, part.width, part.height);
            pass.set_pipeline(&kit.pipelines.room);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.draw(0..3, 0..1);
            if let Some(text) = self.text_area.and_then(|text| text.overlap(part)) {
                pass.set_scissor_rect(text.x, text.y, text.width, text.height);
                pass.set_pipeline(&kit.pipelines.text);
                pass.set_bind_group(0, &self.words_bindings, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }

    /// Copies the kept picture to the screen and draws the label over it.
    pub fn present(&self, kit: &Kit, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&kit.pipelines.copy);
        pass.set_bind_group(0, &self.finished_bindings, &[]);
        pass.draw(0..3, 0..1);
        if let Some(area) = self.label_area {
            pass.set_scissor_rect(area.x, area.y, area.width, area.height);
            pass.set_pipeline(&kit.pipelines.label);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// Lays the kept picture, label included, over the one already on the screen.
    pub fn present_over(&self, kit: &Kit, pass: &mut wgpu::RenderPass<'_>, amount: f64) {
        pass.set_scissor_rect(0, 0, self.screen.width, self.screen.height);
        pass.set_blend_constant(wgpu::Color {
            r: amount,
            g: amount,
            b: amount,
            a: amount,
        });
        pass.set_pipeline(&kit.pipelines.fade);
        pass.set_bind_group(0, &self.finished_bindings, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Makes sure the words on show are in the texture. Returns the share of layer 1 to show.
    fn update_words(
        &mut self,
        target: &Target<'_>,
        writer: &Writer,
        motion: &Motion,
        now: Instant,
    ) -> Result<f32, Error> {
        let Fade { from, to, .. } = &motion.words;
        // After a fade the new words are already in the other layer, so they only swap roles.
        let old = usize::from(self.words[0] != *from && self.words[1] == *from);
        self.write_words(target, writer, old, from)?;
        if from != to {
            self.write_words(target, writer, 1 - old, to)?;
        }
        let amount = motion.words.amount(now);
        Ok(if old == 0 { amount } else { 1.0 - amount })
    }

    fn write_words(
        &mut self,
        target: &Target<'_>,
        writer: &Writer,
        layer: usize,
        words: &Words,
    ) -> Result<(), Error> {
        // The texture starts out cleared, which matches empty words.
        if self.words[layer] != *words {
            let mut pixels = writer.rasterise(words, &self.style)?;
            if self.style.margin > 0 {
                pixels = with_edge(&pixels, &self.style);
            }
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

    #[cfg(test)]
    pub fn use_paper_for_the_picture(&mut self, kit: &Kit) {
        self.picture = kit.covers.paper.clone();
        self.bindings = None;
    }
}
