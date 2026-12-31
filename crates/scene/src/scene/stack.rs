//! The stack of played records in one room. The room's own pictures show all of its places filled.
//! For fewer records there are pictures of the area around the stack, of which only the ones on
//! screen and the next ones are in memory.

use std::sync::Arc;

use runout_desktop::scene::Target;

use super::gpu::{array_view, free_upload_memory, texture, write_layer};
use crate::Error;
use crate::geometry::{Area, Fit};
use crate::loader::{Loading, News, Piece};
use crate::log;
use crate::motion::{Art, RECENT};
use crate::room::Room;

/// What the area looks like with so many records.
struct Part {
    count: usize,
    lights: wgpu::Texture,
    masks: wgpu::Texture,
}

impl Part {
    fn add(&self, target: &Target<'_>, area: &Area, piece: &Piece) {
        let size = (area.width, area.height);
        match piece {
            Piece::Light(layer, pixels) => {
                let bytes = bytemuck::cast_slice(pixels);
                write_layer(target.queue, &self.lights, *layer, size, bytes);
            }
            piece => add_masks(target, &self.masks, area, piece),
        }
    }
}

fn add_masks(target: &Target<'_>, masks: &wgpu::Texture, area: &Area, piece: &Piece) {
    let size = (area.width, area.height);
    match piece {
        Piece::Sleeves(pixels) => write_layer(target.queue, masks, 0, size, pixels),
        Piece::SleevesCutout(pixels) => write_layer(target.queue, masks, 1, size, pixels),
        _ => {}
    }
}

pub struct Stack {
    room: Arc<Room>,
    fit: Fit,
    background: bool,
    /// `None` if there is no stack, or none of it is on screen.
    pub area: Option<Area>,
    /// Masks for the room's own pictures.
    masks: wgpu::Texture,
    parts: Vec<Part>,
    /// The part is `None` once it is no longer wanted.
    loading: Option<(Loading, Option<Part>)>,
    /// Numbers of records whose pictures could not be read. The room's own stand in for them.
    broken: Vec<usize>,
}

impl Stack {
    pub fn new(target: &Target<'_>, room: Arc<Room>, fit: Fit, background: bool) -> Self {
        let area = room.stack_on_screen(&fit, target.size);
        Self {
            masks: masks(target, area.as_ref(), background),
            room,
            fit,
            background,
            area,
            parts: Vec::new(),
            loading: None,
            broken: Vec::new(),
        }
    }

    /// One of the room's own pictures.
    pub fn add(&self, target: &Target<'_>, piece: &Piece) {
        if let Some(area) = &self.area {
            add_masks(target, &self.masks, area, piece);
        }
    }

    /// Whether the room's own pictures show this many records, or have to do.
    fn uses_room(&self, count: usize) -> bool {
        count >= RECENT
            || self.area.is_none()
            || self.room.stack_area.is_none()
            || self.broken.contains(&count)
    }

    /// Whether so many records can be shown.
    pub fn has(&self, count: usize) -> bool {
        self.uses_room(count) || self.part(count).is_some()
    }

    fn part(&self, count: usize) -> Option<&Part> {
        self.parts.iter().find(|part| part.count == count)
    }

    /// Lights and masks to draw so many records with; `room` are the room's own lights.
    pub fn views(&self, count: usize, room: &wgpu::Texture) -> Option<[wgpu::TextureView; 2]> {
        let (lights, masks) = if self.uses_room(count) {
            (room, &self.masks)
        } else {
            let part = self.part(count)?;
            (&part.lights, &part.masks)
        };
        Some([array_view(lights), array_view(masks)])
    }

    /// What lies on each place, the lowest first, for covers given newest first.
    pub fn places(&self, covers: &[Art]) -> [Art; RECENT] {
        // The room's own pictures have a sleeve on every place, and the topmost shows most.
        let filled = if self.uses_room(covers.len()) {
            RECENT
        } else {
            covers.len()
        };
        std::array::from_fn(|place| {
            let art = filled.checked_sub(place + 1).and_then(|i| covers.get(i));
            art.cloned().unwrap_or_default()
        })
    }

    /// Lets go of the pictures for other numbers of records than these two, and takes the next step
    /// towards having both.
    pub fn follow(&mut self, target: &Target<'_>, counts: [usize; 2]) {
        self.parts.retain(|part| counts.contains(&part.count));
        if let Some((loading, part)) = &mut self.loading {
            if part
                .as_ref()
                .is_some_and(|part| !counts.contains(&part.count))
            {
                loading.stop();
                *part = None;
            }
            if part.is_none() && !loading.has_ended() {
                return;
            }
        }
        match self.loading.take() {
            Some((loading, Some(part))) => {
                if let Some(news) = loading.try_next() {
                    self.receive(target, loading, part, news);
                } else {
                    self.loading = Some((loading, Some(part)));
                }
            }
            _ => self.start(target, counts),
        }
    }

    /// The same, but returns only when both are there.
    pub fn wait_for(&mut self, target: &Target<'_>, counts: [usize; 2]) {
        while !counts.iter().all(|count| self.has(*count)) {
            match self.loading.take() {
                Some((loading, Some(part))) => {
                    let news = loading.next();
                    self.receive(target, loading, part, news);
                    free_upload_memory(target);
                }
                _ => self.start(target, counts),
            }
        }
    }

    fn start(&mut self, target: &Target<'_>, counts: [usize; 2]) {
        let Some(count) = counts.into_iter().find(|count| !self.has(*count)) else {
            return;
        };
        let (Some(area), Some(pictures)) = (self.area, self.room.stack_pictures(&self.fit, count))
        else {
            return;
        };
        let layers = self.room.lights.len() as u32;
        let part = Part {
            count,
            lights: texture(
                target.device,
                "lights around the stack",
                (area.width, area.height, layers),
                wgpu::TextureDimension::D2,
                wgpu::TextureFormat::Rgb9e5Ufloat,
            ),
            masks: masks(target, Some(&area), self.background),
        };
        match Loading::stack(pictures, area, self.background) {
            Ok(loading) => self.loading = Some((loading, Some(part))),
            Err(error) => self.give_up(count, &error),
        }
    }

    /// Stops loading. The loader has to be kept until it has ended, because dropping it waits.
    pub fn stop_loading(&mut self) -> Option<Loading> {
        let (mut loading, _) = self.loading.take()?;
        loading.stop();
        Some(loading)
    }

    fn receive(&mut self, target: &Target<'_>, loading: Loading, part: Part, news: News) {
        match news {
            News::Piece(piece) => {
                if let Some(area) = &self.area {
                    part.add(target, area, &piece);
                }
                self.loading = Some((loading, Some(part)));
            }
            News::Done => self.parts.push(part),
            News::Failed(problem) => self.give_up(part.count, &problem.into()),
        }
    }

    fn give_up(&mut self, count: usize, problem: &Error) {
        log::write(&format!(
            "the stack with {count} records could not be loaded: {problem}"
        ));
        self.broken.push(count);
    }

    #[cfg(test)]
    pub fn in_memory(&self) -> Vec<usize> {
        let loading = self.loading.iter().flat_map(|(_, part)| part);
        self.parts
            .iter()
            .chain(loading)
            .map(|part| part.count)
            .collect()
    }
}

/// Sleeves and, without background, the cutout. Empty if there is no area.
fn masks(target: &Target<'_>, area: Option<&Area>, background: bool) -> wgpu::Texture {
    let (width, height) = area.map_or((1, 1), |area| (area.width, area.height));
    texture(
        target.device,
        "sleeves",
        (width, height, if background { 1 } else { 2 }),
        wgpu::TextureDimension::D2,
        wgpu::TextureFormat::Rgba8Unorm,
    )
}
