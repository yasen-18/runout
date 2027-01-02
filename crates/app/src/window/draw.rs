//! Draws the settings window with Direct2D on the processor. That needs no graphics device, which
//! would cost far more memory than this window and could not be opened while a room is loading.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use runout_scene::Picture;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Bitmap,
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
    DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::HDC;
use windows::core::{Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use super::layout::{
    ARTIST, Action, Area, CARD_PICTURE, CONTROLS_HINT, COVER, Control, Kind, LINES, NETWORK, NOTES,
    PHOTO_NAME, Row, SLIDERS, SOURCE, TITLE, WIDTH,
};
use super::sliders::{self, Scale};
use crate::board::Playing;
use crate::settings::{Scene, Settings};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colour(pub u32);

pub const GROUND: Colour = Colour(0x1D1916);
const RAISED: Colour = Colour(0x2E2722);
const HOVERED: Colour = Colour(0x3A312A);
/// Outlines of what can be pressed.
const EDGE: Colour = Colour(0x8A7A6C);
const LINE: Colour = Colour(0x3A322C);
const TEXT: Colour = Colour(0xF4ECE4);
const QUIET: Colour = Colour(0xBDAFA3);
/// Text of what cannot be used at the moment.
const OFF: Colour = Colour(0x9E9288);
const AMBER: Colour = Colour(0xE3A45C);
const ON_AMBER: Colour = Colour(0x1D1916);

pub const NETWORK_TEXT: &str = "Runout goes online to fetch a cover, and only when your player \
    gives its web address instead of the picture. With lyrics on, it also sends the song's title, \
    artist, album and length to lrclib.net. Nothing about you is collected or sent.";

const CONTROLS_TEXT: &str = "Turn the knob to change the volume. Spin the record to move through \
    the song, or click it to play or pause. Click the cover for the next song, the stack for the one \
    before, and the evening lamp for light.";

/// Everything the window shows.
#[derive(Clone, PartialEq)]
pub struct Shown {
    pub settings: Settings,
    pub playing: Playing,
    pub startup_possible: bool,
    pub startup_on: bool,
}

impl Shown {
    pub fn is_on(&self, action: Action) -> bool {
        let settings = &self.settings;
        match action {
            Action::Player(player) => settings.player == player,
            Action::Scene(scene) => settings.scene == scene,
            Action::Framing(framing) => settings.framing == framing,
            Action::HideBackground => !settings.background,
            Action::ShowText => settings.show_text,
            Action::HideCover => settings.hide_cover_while_paused,
            Action::Controls => settings.controls,
            Action::Lyrics => settings.lyrics.on,
            Action::LyricsColour(ink) => settings.lyrics.ink == ink,
            Action::LyricsNeighbours => settings.lyrics.neighbours,
            Action::Startup => self.startup_on,
            Action::ChoosePhoto | Action::ClearPhoto => false,
            Action::Size
            | Action::LyricsSize
            | Action::LyricsTransparency
            | Action::LyricsAcross
            | Action::LyricsDown
            | Action::LyricsTilt
            | Action::LyricsDelay => false,
        }
    }

    pub fn is_usable(&self, action: Action) -> bool {
        use runout_scene::SceneKind::Turntable;
        match action {
            Action::Framing(_) => self.settings.scene != Scene::Always(Turntable),
            Action::Size => !self.settings.background,
            Action::ClearPhoto => self.settings.photo.is_some(),
            Action::Startup => self.startup_possible,
            Action::LyricsSize
            | Action::LyricsTransparency
            | Action::LyricsAcross
            | Action::LyricsDown
            | Action::LyricsTilt
            | Action::LyricsColour(_)
            | Action::LyricsNeighbours
            | Action::LyricsDelay => self.settings.lyrics.on,
            _ => true,
        }
    }
}

/// How a control looks apart from its content.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    pub hovered: bool,
    pub pressed: bool,
    /// Has the keyboard, and the user is using the keyboard.
    pub focused: bool,
    /// For a slider: from where to where the middle of its knob can go, seen from its left edge.
    pub track: (f32, f32),
}

#[derive(Clone, Copy)]
struct Type {
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    align: DWRITE_TEXT_ALIGNMENT,
    wraps: bool,
}

const BODY: Type = Type {
    size: 14.0,
    weight: DWRITE_FONT_WEIGHT_NORMAL,
    align: DWRITE_TEXT_ALIGNMENT_LEADING,
    wraps: false,
};
const HEADING: Type = Type {
    size: 18.0,
    weight: DWRITE_FONT_WEIGHT_SEMI_BOLD,
    ..BODY
};
const SMALL: Type = Type { size: 12.0, ..BODY };
const CENTRED: Type = Type {
    align: DWRITE_TEXT_ALIGNMENT_CENTER,
    ..BODY
};

pub struct Painter {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    writer: IDWriteFactory,
    cover: Option<(Arc<Picture>, ID2D1Bitmap)>,
    /// Drawn pictures of the scenes by file. `None` if a file cannot be read.
    cards: Vec<(PathBuf, Option<ID2D1Bitmap>)>,
    scale: f32,
}

impl Painter {
    pub fn new(scale: f32) -> Result<Self> {
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: PIXELS,
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            ..Default::default()
        };
        // SAFETY: plain COM calls on live objects; the structures outlive the calls.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&properties)?;
            Ok(Self {
                brush: target.CreateSolidColorBrush(&colour(TEXT), None)?,
                target,
                writer: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                cover: None,
                cards: Vec::new(),
                scale,
            })
        }
    }

    /// Draws the window itself. `origin` is the corner of the visible part.
    pub fn window(
        &mut self,
        dc: HDC,
        pixels: &RECT,
        origin: (f32, f32),
        shown: &Shown,
    ) -> Result<()> {
        self.take_cover(shown.playing.cover.as_ref());
        self.draw(dc, pixels, origin, |painter| painter.everything(shown))
    }

    /// Draws one control. `cards` are the picture files for a scene, side by side.
    pub fn control(
        &mut self,
        dc: HDC,
        pixels: &RECT,
        control: &Control,
        look: Look,
        shown: &Shown,
        cards: &[PathBuf],
    ) -> Result<()> {
        let cards: Vec<_> = cards.iter().map(|file| self.card(file)).collect();
        let area = control.area;
        self.draw(dc, pixels, (area.x, area.y), |painter| {
            let usable = shown.is_usable(control.action);
            let is_on = shown.is_on(control.action);
            match control.kind {
                Kind::Radio | Kind::Button => painter.button(control, look, is_on, usable),
                Kind::Card => painter.scene(control, look, is_on, &cards),
                Kind::Switch => painter.switch(control, look, is_on, usable),
                Kind::Slider => painter.slider(control, look, &shown.settings, usable),
            }
        })
    }

    fn draw(
        &self,
        dc: HDC,
        pixels: &RECT,
        origin: (f32, f32),
        paint: impl FnOnce(&Self) -> Result<()>,
    ) -> Result<()> {
        // SAFETY: the caller keeps `dc` valid during the call, and `BeginDraw` is always followed by
        // `EndDraw`.
        unsafe {
            self.target.BindDC(dc, pixels)?;
            self.target
                .SetTransform(&Matrix3x2::translation(-origin.0, -origin.1));
            self.target.BeginDraw();
            self.target.Clear(Some(&colour(GROUND)));
            let painted = paint(self);
            self.target.EndDraw(None, None).and(painted)
        }
    }

    fn everything(&self, shown: &Shown) -> Result<()> {
        let playing = &shown.playing;
        match &self.cover {
            Some((_, cover)) => self.picture(cover, &COVER, 4.0)?,
            None => {
                self.fill(&COVER, 4.0, RAISED);
                self.record(&COVER);
            }
        }
        let title = if playing.title.is_empty() {
            "No music yet"
        } else {
            &playing.title
        };
        self.text(title, &TITLE, HEADING, TEXT)?;
        self.text(&playing.artist, &ARTIST, BODY, TEXT)?;
        let source = match &playing.source {
            Some(source) => format!("From {source}"),
            None => "Nothing is playing. Start a song and it appears here.".into(),
        };
        self.text(&source, &SOURCE, SMALL, QUIET)?;
        for y in LINES {
            self.fill(
                &Area::new(COVER.x, y, WIDTH - 2.0 * COVER.x, 1.0),
                0.0,
                LINE,
            );
        }

        let settings = &shown.settings;
        let row_colour = |action| if shown.is_usable(action) { TEXT } else { OFF };
        let view = Action::Framing(settings.framing);
        self.text("View", &Row::View.area(), BODY, row_colour(view))?;
        let at_the_end = Type {
            align: DWRITE_TEXT_ALIGNMENT_TRAILING,
            ..BODY
        };
        for (row, action, label, _) in SLIDERS {
            let colour = row_colour(action);
            self.text(label, &row.area(), BODY, colour)?;
            let value = sliders::text(settings, action);
            self.text(&value, &row.value(), at_the_end, colour)?;
        }
        let ink = row_colour(Action::LyricsColour(settings.lyrics.ink));
        self.text("Colour", &Row::LyricsColour.area(), BODY, ink)?;
        self.text("Photo in the frame", &Row::Photo.area(), BODY, TEXT)?;
        let photo = settings.photo.as_ref().and_then(|photo| photo.file_name());
        let photo = match photo {
            None => "Our own painting".into(),
            Some(_) if playing.photo_failed => "This picture cannot be opened".into(),
            Some(name) => name.to_string_lossy(),
        };
        self.text(&photo, &PHOTO_NAME, SMALL, QUIET)?;
        let wrapped = Type {
            wraps: true,
            ..SMALL
        };
        self.text(CONTROLS_TEXT, &CONTROLS_HINT, wrapped, QUIET)?;
        self.text(NETWORK_TEXT, &NETWORK, wrapped, QUIET)
    }

    /// Stands in for a missing cover.
    fn record(&self, area: &Area) {
        let centre = (area.x + area.w / 2.0, area.y + area.h / 2.0);
        self.disc(centre, area.h * 0.36, GROUND);
        self.disc(centre, area.h * 0.13, AMBER);
        self.disc(centre, area.h * 0.02, GROUND);
    }

    fn button(&self, control: &Control, look: Look, is_on: bool, usable: bool) -> Result<()> {
        // Room for the focus ring.
        let area = control.area.inset(2.0);
        let is_lit = is_on && usable;
        let fill = match (is_lit, look.hovered || look.pressed) {
            (true, _) => AMBER,
            (false, true) => HOVERED,
            (false, false) => RAISED,
        };
        self.fill(&area, 5.0, fill);
        if !is_lit {
            self.outline(&area.inset(0.5), 5.0, 1.0, if usable { EDGE } else { LINE });
        }
        let text = match (is_lit, usable) {
            (true, _) => ON_AMBER,
            (false, true) => TEXT,
            (false, false) => OFF,
        };
        self.text(control.label, &area, CENTRED, text)?;
        self.focus(&control.area, look);
        Ok(())
    }

    fn scene(
        &self,
        control: &Control,
        look: Look,
        is_on: bool,
        pictures: &[Option<ID2D1Bitmap>],
    ) -> Result<()> {
        let whole = control.area;
        let area = Area::new(whole.x, whole.y, whole.w, CARD_PICTURE).inset(4.0);
        let share = area.w / pictures.len() as f32;
        for (i, picture) in pictures.iter().enumerate() {
            let part = Area::new(area.x + i as f32 * share, area.y, share, area.h);
            self.within(&part, || match picture {
                Some(picture) => self.picture(picture, &area, 5.0),
                None => {
                    self.fill(&area, 5.0, RAISED);
                    self.record(&area);
                    Ok(())
                }
            })?;
        }
        if is_on {
            self.outline(&area.inset(-1.5), 6.0, 2.5, AMBER);
        } else if look.hovered {
            self.outline(&area.inset(-0.5), 6.0, 1.0, EDGE);
        }
        let below = whole.y + CARD_PICTURE;
        let name = Area::new(whole.x, below, whole.w, whole.bottom() - below - 2.0);
        self.text(
            control.label,
            &name,
            CENTRED,
            if is_on { AMBER } else { TEXT },
        )?;
        self.focus(&whole, look);
        Ok(())
    }

    /// Nothing that `paint` draws outside of `area` is seen.
    fn within(&self, area: &Area, paint: impl FnOnce() -> Result<()>) -> Result<()> {
        let edges = D2D_RECT_F {
            left: area.x,
            top: area.y,
            right: area.right(),
            bottom: area.bottom(),
        };
        // SAFETY: as in `fill`; every clip is taken back.
        unsafe {
            self.target
                .PushAxisAlignedClip(&edges, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let painted = paint();
            self.target.PopAxisAlignedClip();
            painted
        }
    }

    fn switch(&self, control: &Control, look: Look, is_on: bool, usable: bool) -> Result<()> {
        let row = control.area;
        self.text(control.label, &row, BODY, if usable { TEXT } else { OFF })?;
        if control.action == Action::Startup && !usable {
            self.note("Only for the installed Runout", &row)?;
        }
        if control.action == Action::HideBackground {
            self.note("Your own wallpaper shows behind the record player", &row)?;
        }
        if control.action == Action::Lyrics {
            self.note("In time with the music, if lrclib.net has the song", &row)?;
        }
        let track = Area::new(row.right() - 46.0, row.y + 9.0, 42.0, 22.0);
        let knob = |x| (x, track.y + track.h / 2.0);
        if is_on {
            self.fill(&track, 11.0, AMBER);
            self.disc(knob(track.right() - 11.0), 7.0, ON_AMBER);
        } else {
            let fill = if look.hovered { HOVERED } else { RAISED };
            let edge = if usable { EDGE } else { LINE };
            self.fill(&track, 11.0, fill);
            self.outline(&track.inset(0.5), 10.5, 1.0, edge);
            self.disc(knob(track.x + 11.0), 6.0, if usable { QUIET } else { EDGE });
        }
        self.focus(&row.inset(1.0), look);
        Ok(())
    }

    fn note(&self, text: &str, row: &Area) -> Result<()> {
        let area = Area::new(NOTES, row.y, row.right() - 60.0 - NOTES, row.h);
        self.text(text, &area, SMALL, QUIET)
    }

    fn slider(
        &self,
        control: &Control,
        look: Look,
        settings: &Settings,
        usable: bool,
    ) -> Result<()> {
        let area = control.area;
        let middle = area.y + area.h / 2.0;
        let (start, end) = (area.x + look.track.0, area.x + look.track.1);
        let share = Scale::of(control.action).map_or(0.0, |scale| {
            let step = scale.step_for(sliders::value(settings, control.action));
            step as f32 / scale.steps() as f32
        });
        let at = start + (end - start) * share;
        let bar = |from: f32, to: f32| Area::new(from, middle - 2.0, to - from, 4.0);
        self.fill(&bar(start, end), 2.0, if usable { EDGE } else { LINE });
        if usable {
            self.fill(&bar(start, at), 2.0, AMBER);
        }
        self.disc((at, middle), 8.0, if usable { AMBER } else { EDGE });
        self.focus(&area.inset(1.0), look);
        Ok(())
    }

    fn focus(&self, area: &Area, look: Look) {
        if look.focused {
            self.outline(&area.inset(1.0), 6.0, 2.0, TEXT);
        }
    }

    fn fill(&self, area: &Area, radius: f32, with: Colour) {
        // SAFETY: live objects, between `BeginDraw` and `EndDraw`; the shape outlives the call.
        unsafe {
            self.brush.SetColor(&colour(with));
            self.target
                .FillRoundedRectangle(&rounded(area, radius), &self.brush);
        }
    }

    fn outline(&self, area: &Area, radius: f32, width: f32, with: Colour) {
        // SAFETY: as in `fill`.
        unsafe {
            self.brush.SetColor(&colour(with));
            self.target
                .DrawRoundedRectangle(&rounded(area, radius), &self.brush, width, None);
        }
    }

    fn disc(&self, centre: (f32, f32), radius: f32, with: Colour) {
        let disc = D2D1_ELLIPSE {
            point: Vector2 {
                X: centre.0,
                Y: centre.1,
            },
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: as in `fill`.
        unsafe {
            self.brush.SetColor(&colour(with));
            self.target.FillEllipse(&disc, &self.brush);
        }
    }

    /// Fills the area, cutting off what sticks out at two sides.
    fn picture(&self, picture: &ID2D1Bitmap, area: &Area, radius: f32) -> Result<()> {
        // SAFETY: as in `fill`. The brush is made for this one use.
        unsafe {
            let size = picture.GetSize();
            let scale = (area.w / size.width).max(area.h / size.height);
            let left = area.x + (area.w - size.width * scale) / 2.0;
            let top = area.y + (area.h - size.height * scale) / 2.0;
            let brush = self.target.CreateBitmapBrush(picture, None, None)?;
            brush.SetInterpolationMode(D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
            brush.SetTransform(&Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: left,
                M32: top,
            });
            self.target
                .SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.target
                .FillRoundedRectangle(&rounded(area, radius), &brush);
        }
        Ok(())
    }

    /// Centred between top and bottom. Ends in an ellipsis if it does not fit.
    fn text(&self, text: &str, area: &Area, kind: Type, with: Colour) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: as in `fill`; the text outlives the call that copies it.
        unsafe {
            let format = self.writer.CreateTextFormat(
                w!("Segoe UI Variable Text"),
                None,
                kind.weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                kind.size,
                w!(""),
            )?;
            format.SetTextAlignment(kind.align)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            format.SetWordWrapping(if kind.wraps {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            let ellipsis = self.writer.CreateEllipsisTrimmingSign(&format)?;
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                ..Default::default()
            };
            format.SetTrimming(&trimming, &ellipsis)?;
            let layout = self
                .writer
                .CreateTextLayout(&text, &format, area.w, area.h)?;
            self.brush.SetColor(&colour(with));
            let corner = Vector2 {
                X: area.x,
                Y: area.y,
            };
            self.target
                .DrawTextLayout(corner, &layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        Ok(())
    }

    fn take_cover(&mut self, cover: Option<&Arc<Picture>>) {
        let is_same = match (&self.cover, cover) {
            (Some((old, _)), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !is_same {
            // Without the picture the window shows its stand-in.
            self.cover = cover.and_then(|cover| {
                let bitmap = self.bitmap(cover, COVER.w).ok()?;
                Some((cover.clone(), bitmap))
            });
        }
    }

    fn card(&mut self, file: &Path) -> Option<ID2D1Bitmap> {
        if let Some((_, card)) = self.cards.iter().find(|(known, _)| known == file) {
            return card.clone();
        }
        let card = std::fs::read(file)
            .ok()
            .and_then(|bytes| runout_scene::image::decode(&bytes, 1024).ok())
            .and_then(|picture| self.bitmap(&picture, 190.0).ok());
        self.cards.push((file.into(), card.clone()));
        card
    }

    /// `side` is the shorter side it will be drawn with. Direct2D's own scaling skips pixels when
    /// it shrinks a picture to less than half, so that much is done here.
    fn bitmap(&self, picture: &Picture, side: f32) -> Result<ID2D1Bitmap> {
        let (width, height) = picture.size();
        let wanted = (side * self.scale).max(1.0);
        let step = ((width.min(height) as f32 / wanted) as u32).max(1);
        let (size, pixels) = shrink((width, height), picture.pixels(), step);
        let properties = D2D1_BITMAP_PROPERTIES {
            pixelFormat: PIXELS,
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size_in_pixels = D2D_SIZE_U {
            width: size.0,
            height: size.1,
        };
        // SAFETY: `pixels` holds that many rows of four bytes a pixel, and is copied.
        unsafe {
            self.target.CreateBitmap(
                size_in_pixels,
                Some(pixels.as_ptr().cast()),
                size.0 * 4,
                &properties,
            )
        }
    }
}

const PIXELS: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT {
    format: DXGI_FORMAT_B8G8R8A8_UNORM,
    alphaMode: D2D1_ALPHA_MODE_IGNORE,
};

/// Averages blocks of `step` by `step` pixels, and turns RGBA into BGRA.
fn shrink((width, height): (u32, u32), rgba: &[u8], step: u32) -> ((u32, u32), Vec<u8>) {
    let size = ((width / step).max(1), (height / step).max(1));
    let step_x = step.min(width);
    let step_y = step.min(height);
    let mut pixels = Vec::with_capacity(size.0 as usize * size.1 as usize * 4);
    for y in 0..size.1 {
        for x in 0..size.0 {
            let mut sums = [0u32; 3];
            for row in y * step..y * step + step_y {
                let start = (row as usize * width as usize + (x * step) as usize) * 4;
                for pixel in rgba[start..start + step_x as usize * 4].as_chunks::<4>().0 {
                    for (sum, value) in sums.iter_mut().zip(pixel) {
                        *sum += u32::from(*value);
                    }
                }
            }
            let [r, g, b] = sums.map(|sum| (sum / (step_x * step_y)) as u8);
            pixels.extend([b, g, r, 255]);
        }
    }
    (size, pixels)
}

fn colour(Colour(rgb): Colour) -> D2D1_COLOR_F {
    let part = |shift: u32| (rgb >> shift & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F {
        r: part(16),
        g: part(8),
        b: part(0),
        a: 1.0,
    }
}

fn rounded(area: &Area, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: area.x,
            top: area.y,
            right: area.right(),
            bottom: area.bottom(),
        },
        radiusX: radius,
        radiusY: radius,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brightness(with: Colour) -> f32 {
        let linear = |value: f32| {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        let c = colour(with);
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }

    /// As defined by the Web Content Accessibility Guidelines.
    fn contrast(a: Colour, b: Colour) -> f32 {
        let (a, b) = (brightness(a), brightness(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_text_can_be_read() {
        assert!((contrast(Colour(0), Colour(0xFFFFFF)) - 21.0).abs() < 0.01);
        for (text, ground) in [
            (TEXT, GROUND),
            (TEXT, RAISED),
            (TEXT, HOVERED),
            (QUIET, GROUND),
            (OFF, GROUND),
            (OFF, RAISED),
            (AMBER, GROUND),
            (ON_AMBER, AMBER),
        ] {
            let contrast = contrast(text, ground);
            assert!(contrast >= 4.5, "{text:?} on {ground:?}: {contrast:.2}");
        }
        for ground in [GROUND, RAISED] {
            assert!(contrast(EDGE, ground) >= 3.0, "outlines on {ground:?}");
        }
    }

    #[test]
    fn shrinking_averages_and_swaps_the_colours() {
        let row = |a: u8, b: u8| [a, 0, 10, 255, b, 0, 30, 255, 9, 9, 9, 255];
        let pixels = [row(100, 200), row(200, 100)].concat();
        let (size, small) = shrink((3, 2), &pixels, 2);
        assert_eq!((size, small), ((1, 1), vec![20, 0, 150, 255]));
        let (size, same) = shrink((3, 2), &pixels, 1);
        assert_eq!((size, &same[..4]), ((3, 2), &[10, 0, 100, 255][..]));
        // Very flat pictures keep at least one row.
        assert_eq!(shrink((8, 1), &[7; 32], 4).0, (2, 1));
    }
}
