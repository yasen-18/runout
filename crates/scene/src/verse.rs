//! Lines of a song as pictures: the one being sung in the middle, its neighbours above and below.

use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_RANGE,
    IDWriteTextLayout,
};
use windows_numerics::Vector2;

use crate::Error;
use crate::state::Verse;
use crate::text::{Writer, tidy, with_edge};

/// How solid the neighbours are next to the line being sung.
const NEIGHBOUR_STRENGTH: f32 = 0.55;
/// Their letters' size next to its letters.
pub const NEIGHBOUR_SIZE: f32 = 0.74;
/// Longer lines get smaller letters, so that they never fill the screen.
const MOST_ROWS: u32 = 2;
const SMALLEST_SHRINK: f32 = 0.5;

/// Sizes in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub width: u32,
    pub height: u32,
    /// Size of the letters in the middle.
    pub font: f32,
    /// Free space on every side for the soft edge around the letters.
    pub margin: u32,
    pub neighbours: bool,
}

impl Paper {
    pub fn new(width: f64, font: f64, neighbours: bool) -> Self {
        let margin = (font * 0.8).ceil();
        let rows = f64::from(MOST_ROWS);
        let around = if neighbours {
            Self::gap(font) + rows * row(font * f64::from(NEIGHBOUR_SIZE))
        } else {
            0.0
        };
        let height = 2.0 * (rows / 2.0 * row(font) + around + margin);
        Self {
            width: (width + 2.0 * margin).ceil().max(1.0) as u32,
            height: height.ceil().max(1.0) as u32,
            font: font as f32,
            margin: margin as u32,
            neighbours,
        }
    }

    fn gap(font: f64) -> f64 {
        font * 0.35
    }

    /// Half the height of three lines that need one row each.
    pub fn usual_reach(font: f64, neighbours: bool) -> f64 {
        let around = if neighbours {
            Self::gap(font) + row(font * f64::from(NEIGHBOUR_SIZE))
        } else {
            0.0
        };
        row(font) / 2.0 + around
    }
}

/// Height of one row of text, roughly as fonts have it.
fn row(font: f64) -> f64 {
    font * 1.36
}

pub struct Drawn {
    /// How much of each pixel is text and how much is the edge, two bytes a pixel.
    pub pixels: Vec<u8>,
    /// How far the middle of the line before is above the middle of the paper.
    pub step: f32,
}

pub fn draw(writer: &Writer, verse: &Verse, paper: &Paper) -> Result<Drawn, Error> {
    let width = paper.width as f32 - 2.0 * paper.margin as f32;
    let small = paper.font * NEIGHBOUR_SIZE;
    let gap = Paper::gap(f64::from(paper.font)) as f32;
    let line = Block::new(
        writer,
        &verse.line,
        paper.font,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        width,
    )?;
    let before = Block::new(
        writer,
        &verse.before,
        small,
        DWRITE_FONT_WEIGHT_NORMAL,
        width,
    )?;
    let after = Block::new(
        writer,
        &verse.after,
        small,
        DWRITE_FONT_WEIGHT_NORMAL,
        width,
    )?;

    let middle = paper.height as f32 / 2.0;
    let top = middle - line.height / 2.0;
    let mut blocks = vec![(&line, top, 1.0)];
    if paper.neighbours {
        blocks.push((&before, top - gap - before.height, NEIGHBOUR_STRENGTH));
        blocks.push((&after, top + line.height + gap, NEIGHBOUR_STRENGTH));
    }
    let left = paper.margin as f32;
    let text = writer.canvas((paper.width, paper.height), |canvas| {
        for (block, top, strength) in blocks {
            if let Some(layout) = &block.layout {
                canvas.text(layout, Vector2 { X: left, Y: top }, strength)?;
            }
        }
        Ok(())
    })?;
    Ok(Drawn {
        pixels: with_edge(&text, paper.width, paper.margin),
        step: (line.height + before.height) / 2.0 + gap,
    })
}

struct Block {
    /// `None` if there is nothing to write.
    layout: Option<IDWriteTextLayout>,
    height: f32,
}

impl Block {
    fn new(
        writer: &Writer,
        text: &str,
        font: f32,
        weight: DWRITE_FONT_WEIGHT,
        width: f32,
    ) -> Result<Self, Error> {
        let text = tidy(text);
        if text.is_empty() {
            return Ok(Self {
                layout: None,
                height: row(f64::from(font)) as f32,
            });
        }
        let layout = writer.paragraph(&text, font, weight, width)?;
        let everything = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: text.encode_utf16().count() as u32,
        };
        let mut shrink = 1.0f32;
        let height = loop {
            let mut metrics = Default::default();
            // SAFETY: plain COM calls on a live object with a valid out-parameter.
            let widest_word = unsafe {
                layout.GetMetrics(&mut metrics)?;
                layout.DetermineMinWidth()?
            };
            let fits = metrics.lineCount <= MOST_ROWS && widest_word <= width;
            if fits || shrink <= SMALLEST_SHRINK {
                break metrics.height;
            }
            shrink -= 0.1;
            // SAFETY: as above.
            unsafe { layout.SetFontSize(font * shrink, everything)? };
        };
        Ok(Self {
            layout: Some(layout),
            height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verse(before: &str, line: &str, after: &str) -> Verse {
        Verse {
            before: before.into(),
            line: line.into(),
            after: after.into(),
        }
    }

    fn drawn(verse: &Verse, paper: &Paper) -> Drawn {
        let writer = Writer::new().expect("writer");
        draw(&writer, verse, paper).expect("drawn")
    }

    /// First and last row with letters.
    fn rows(paper: &Paper, drawn: &Drawn) -> Option<(usize, usize)> {
        let rows = drawn.pixels.chunks(paper.width as usize * 2);
        let used: Vec<bool> = rows
            .map(|row| row.as_chunks::<2>().0.iter().any(|pixel| pixel[0] > 60))
            .collect();
        Some((
            used.iter().position(|used| *used)?,
            used.iter().rposition(|used| *used)?,
        ))
    }

    #[test]
    fn the_line_being_sung_is_in_the_middle() {
        let paper = Paper::new(800.0, 36.0, true);
        let alone = drawn(&verse("", "a quiet lantern", ""), &paper);
        let (top, bottom) = rows(&paper, &alone).expect("text");
        assert!((top + bottom).abs_diff(paper.height as usize) < 20);
        let three = drawn(&verse("one", "a quiet lantern", "two"), &paper);
        let (higher, lower) = rows(&paper, &three).expect("text");
        assert!(higher < top - 20 && lower > bottom + 20);
    }

    #[test]
    fn the_neighbours_can_be_left_out() {
        let paper = Paper::new(800.0, 36.0, false);
        let words = drawn(&verse("one", "a quiet lantern", "two"), &paper);
        let alone = drawn(&verse("", "a quiet lantern", ""), &paper);
        assert!(words.pixels == alone.pixels);
    }

    #[test]
    fn a_step_leads_from_one_line_to_the_next() {
        let paper = Paper::new(800.0, 36.0, true);
        let step = drawn(&verse("one", "two", "three"), &paper).step;
        assert!((f64::from(step) - Paper::usual_reach(36.0, true)).abs() < 20.0);
    }

    #[test]
    fn long_lines_stay_on_the_paper() {
        let paper = Paper::new(500.0, 40.0, true);
        for word in ["lantern ", "lantern", "灯", "фенер "] {
            let long = word.repeat(200 / word.chars().count());
            let drawn = drawn(&verse(&long, &long, &long), &paper);
            let edge = paper.margin as usize / 2;
            for row in drawn.pixels.chunks(paper.width as usize * 2) {
                let letters = |pixels: &[u8]| pixels.iter().step_by(2).any(|value| *value > 60);
                assert!(!letters(&row[..edge * 2]) && !letters(&row[row.len() - edge * 2..]));
            }
        }
    }

    #[test]
    fn nothing_draws_nothing() {
        let paper = Paper::new(500.0, 40.0, true);
        assert!(
            drawn(&verse("", " ", ""), &paper)
                .pixels
                .iter()
                .all(|v| *v == 0)
        );
    }
}
