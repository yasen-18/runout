//! The lyrics, drawn over the finished picture. Both states of a change are kept in a texture, and
//! the shader slides and fades between them.

use std::sync::Arc;
use std::time::Instant;

use runout_desktop::scene::Target;

use super::gpu::{array_view, sampler_entry, texture, view_entry, write_layer};
use super::live::Kit;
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
        let (left, top) = page.corner;
        let (width, height) = (self.paper.width, self.paper.height);
        let [red, green, blue] = page.edge;
        let uniforms = Uniforms {
            place: [left as f32, top as f32, width as f32, height as f32],
            ink: page.ink,
            edge: [red, green, blue, opacity],
            layers,
        };
        target
            .queue
            .write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));
        self.area = on_screen((left, top), (width, height), target.size);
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

    pub fn present(&self, kit: &Kit, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(area) = &self.area {
            pass.set_scissor_rect(area.x, area.y, area.width, area.height);
            pass.set_pipeline(&kit.pipelines.lyrics);
            pass.set_bind_group(0, &self.bindings, &[]);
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

fn on_screen(corner: (i32, i32), size: (u32, u32), screen: (u32, u32)) -> Option<Area> {
    let part = |from: i32, length: u32, most: u32| {
        let most = i64::from(most);
        let start = i64::from(from).clamp(0, most);
        let end = (i64::from(from) + i64::from(length)).clamp(0, most);
        (end > start).then_some((start as u32, (end - start) as u32))
    };
    let (x, width) = part(corner.0, size.0, screen.0)?;
    let (y, height) = part(corner.1, size.1, screen.1)?;
    Some(Area {
        x,
        y,
        width,
        height,
    })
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

    #[test]
    fn only_the_part_on_the_screen_is_drawn() {
        let screen = (100, 50);
        let area = |x, y, width, height| Area {
            x,
            y,
            width,
            height,
        };
        assert_eq!(
            on_screen((-10, 5), (30, 60), screen),
            Some(area(0, 5, 20, 45))
        );
        assert_eq!(
            on_screen((90, -5), (30, 10), screen),
            Some(area(90, 0, 10, 5))
        );
        assert_eq!(on_screen((-30, 5), (30, 10), screen), None);
        assert_eq!(on_screen((5, 50), (30, 10), screen), None);
    }
}
