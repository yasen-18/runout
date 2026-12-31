//! The lyrics, drawn over the finished picture but behind the room's things. Both states of a change
//! are kept in a texture, and the shader slides and fades between them.

use std::sync::Arc;
use std::time::Instant;

use glam::DVec2;
use runout_desktop::scene::Target;

use super::gpu::{array_view, sampler_entry, texture, view_entry, write_layer};
use super::live::{Kit, LiveRoom};
use crate::Error;
use crate::geometry::Area;
use crate::layout::Page;
use crate::motion::Fade;
use crate::state::Verse;
use crate::verse::{Paper, draw};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    place: [f32; 4],
    tilt: [f32; 4],
    ink: [f32; 4],
    edge: [f32; 4],
    layers: [f32; 4],
}

/// What is in one layer of the texture.
#[derive(Clone, Default)]
struct Layer {
    verse: Option<Arc<Verse>>,
    step: f32,
}

pub struct Lyrics {
    paper: Paper,
    texture: wgpu::Texture,
    uniforms: wgpu::Buffer,
    bindings: wgpu::BindGroup,
    layers: [Layer; 2],
    /// `None` if they are beyond the screen.
    area: Option<Area>,
}

impl Lyrics {
    pub fn new(target: &Target<'_>, kit: &Kit, page: &Page) -> Self {
        let device = target.device;
        let texture = texture(
            device,
            "lyrics",
            (page.paper.width, page.paper.height, 2),
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::Rg8Unorm,
        );
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lyrics"),
            size: size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lyrics"),
            layout: &kit.pipelines.lyrics.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                view_entry(1, &array_view(&texture)),
                sampler_entry(2, &kit.art_sampler),
            ],
        });
        Self {
            paper: page.paper,
            texture,
            uniforms,
            bindings,
            // The texture starts out cleared, which matches no verse.
            layers: Default::default(),
            area: None,
        }
    }

    /// Whether the page only differs in where it is and in its colours.
    pub fn has_paper(&self, page: &Page) -> bool {
        self.paper == page.paper
    }

    /// `slides` says whether a line may move to the place of the one before.
    pub fn write(
        &mut self,
        target: &Target<'_>,
        kit: &Kit,
        page: &Page,
        opacity: f32,
        (fade, now): (&Fade<Option<Arc<Verse>>>, Instant),
        slides: bool,
    ) -> Result<(), Error> {
        // After a fade the new verse is already in the other layer, so they only swap roles.
        let [first, second] = &self.layers;
        let old = usize::from(first.verse != fade.from && second.verse == fade.from);
        let new = 1 - old;
        self.write_layer(target, kit, old, &fade.from)?;
        if fade.from != fade.to {
            self.write_layer(target, kit, new, &fade.to)?;
        }

        let amount = fade.amount(now);
        let step = if slides && follows(&fade.from, &fade.to) {
            self.layers[new].step
        } else {
            0.0
        };
        let mut layers = [0.0; 4];
        layers[old] = 1.0 - amount;
        layers[new] = amount;
        layers[2 + old] = -step * amount;
        layers[2 + new] = step * (1.0 - amount);
        let half = DVec2::new(f64::from(self.paper.width), f64::from(self.paper.height)) / 2.0;
        let [red, green, blue] = page.edge;
        let uniforms = Uniforms {
            place: [page.middle.x, page.middle.y, half.x, half.y].map(|value| value as f32),
            tilt: [
                page.lean.cos,
                page.lean.sin,
                page.lean.eye,
                page.lean.samples(half.y),
            ]
            .map(|value| value as f32),
            ink: page.ink,
            edge: [red, green, blue, opacity],
            layers,
        };
        target
            .queue
            .write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));
        let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .map(|(x, y)| page.middle + page.lean.on_screen(half * DVec2::new(x, y)));
        self.area = Area::around(corners, 1.0, target.size);
        Ok(())
    }

    fn write_layer(
        &mut self,
        target: &Target<'_>,
        kit: &Kit,
        layer: usize,
        verse: &Option<Arc<Verse>>,
    ) -> Result<(), Error> {
        if self.layers[layer].verse == *verse {
            return Ok(());
        }
        let nothing = Verse::default();
        let drawn = draw(
            &kit.writer,
            verse.as_deref().unwrap_or(&nothing),
            &self.paper,
        )?;
        let size = (self.paper.width, self.paper.height);
        write_layer(
            target.queue,
            &self.texture,
            layer as u32,
            size,
            &drawn.pixels,
        );
        self.layers[layer] = Layer {
            verse: verse.clone(),
            step: drawn.step,
        };
        Ok(())
    }

    /// `room` is the one they were placed in.
    pub fn present(&self, kit: &Kit, pass: &mut wgpu::RenderPass<'_>, room: &LiveRoom) {
        if let (Some(area), Some(things)) = (&self.area, room.things()) {
            pass.set_scissor_rect(area.x, area.y, area.width, area.height);
            pass.set_pipeline(&kit.pipelines.lyrics);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.set_bind_group(1, things, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

/// Whether `new` is what comes right after `old` in the song, rather than after a jump.
fn follows(old: &Option<Arc<Verse>>, new: &Option<Arc<Verse>>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => old.line == new.before && old.after == new.line,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_next_line_slides() {
        let verse = |before: &str, line: &str, after: &str| {
            Some(Arc::new(Verse {
                before: before.into(),
                line: line.into(),
                after: after.into(),
            }))
        };
        let (one, two) = (verse("a", "b", "c"), verse("b", "c", "d"));
        assert!(follows(&one, &two));
        assert!(!follows(&two, &one) && !follows(&None, &one) && !follows(&one, &None));
        assert!(!follows(&one, &verse("b", "x", "d")));
    }
}
