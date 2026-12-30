//! Covers on the GPU, shared by the room on screen and the one about to replace it.

use std::sync::Arc;

use runout_desktop::scene::Target;

use super::gpu::{extent, free_upload_memory, texture, write_layer};
use crate::geometry::square_crop;
use crate::motion::Art;
use crate::shrink;
use crate::state::Picture;

/// Display-encoded colour of a sleeve or label without a picture: warm paper.
pub const PAPER: [u8; 4] = [242, 229, 208, 255];
const MOST_SPARE: usize = 3;

struct Cover {
    picture: Arc<Picture>,
    /// The room's wish. The texture is smaller if the picture is.
    side: u32,
    view: wgpu::TextureView,
}

pub struct Covers {
    pub paper: wgpu::TextureView,
    shown: Vec<Cover>,
    /// Textures of covers no longer shown, used again for the next ones: the driver is slow to give
    /// memory back, so new textures for every song would add up.
    spare: Vec<wgpu::Texture>,
}

impl Covers {
    pub fn new(target: &Target<'_>) -> Self {
        let paper = texture(
            target.device,
            "paper",
            (1, 1, 1),
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        write_layer(target.queue, &paper, 0, (1, 1), &PAPER);
        Self {
            paper: paper.create_view(&Default::default()),
            shown: Vec::new(),
            spare: Vec::new(),
        }
    }

    /// Lets go of every cover that is not in `arts` or not in one of these sizes.
    pub fn keep_only(&mut self, arts: &[Art], sides: &[u32]) {
        let (kept, gone): (Vec<_>, Vec<_>) = self.shown.drain(..).partition(|cover| {
            sides.contains(&cover.side)
                && arts.iter().any(|art| {
                    art.0
                        .as_ref()
                        .is_some_and(|art| Arc::ptr_eq(art, &cover.picture))
                })
        });
        self.shown = kept;
        for cover in gone {
            if self.spare.len() == MOST_SPARE {
                self.spare.remove(0);
            }
            self.spare.push(cover.view.texture().clone());
        }
    }

    /// Another room wants other sizes, so the spare textures would only take up memory.
    pub fn drop_spare(&mut self) {
        self.spare.clear();
    }

    /// `None` if it has to be uploaded first.
    pub fn find(&self, target: &Target<'_>, art: &Art, side: u32) -> Option<wgpu::TextureView> {
        let Some(picture) = &art.0 else {
            return Some(self.paper.clone());
        };
        let (width, height) = picture.size();
        if width.max(height) > target.device.limits().max_texture_dimension_2d {
            return Some(self.paper.clone());
        }
        self.shown
            .iter()
            .find(|cover| cover.side == side && Arc::ptr_eq(&cover.picture, picture))
            .map(|cover| cover.view.clone())
    }

    /// Puts the middle square of a cover on the GPU, no larger than `side`.
    pub fn upload(&mut self, target: &Target<'_>, art: &Art, side: u32) {
        let Some(picture) = &art.0 else { return };
        let (width, height) = picture.size();
        let length = width.min(height).min(side);
        let size = (length, length);
        let fits = |texture: &wgpu::Texture| (texture.width(), texture.height()) == size;
        // The GPU works in order, so a texture can be filled again right after its last use.
        let texture = match self.spare.iter().position(fits) {
            Some(i) => self.spare.swap_remove(i),
            None => mipped(target.device, size),
        };
        let levels = shrink::levels(picture, size, square_crop(width, height));
        write_levels(target.queue, &texture, &levels);
        // A few milliseconds once per song. Without it, the memory of several songs piles up.
        free_upload_memory(target);
        self.shown.push(Cover {
            picture: picture.clone(),
            side,
            view: texture.create_view(&Default::default()),
        });
    }
}

/// A picture with all its mip levels, still empty.
pub fn mipped(device: &wgpu::Device, size: (u32, u32)) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("cover"),
        size: extent(size.0, size.1, 1),
        mip_level_count: size.0.max(size.1).ilog2() + 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        texture_binding_view_dimension: None,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

pub fn write_levels(queue: &wgpu::Queue, texture: &wgpu::Texture, levels: &[Vec<u8>]) {
    for (level, pixels) in (0..).zip(levels) {
        let width = (texture.width() >> level).max(1);
        let height = (texture.height() >> level).max(1);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level: level,
                ..texture.as_image_copy()
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
            extent(width, height, 1),
        );
    }
}
