//! Lines of a song as pictures: the one being sung in the middle, its neighbours above and below.

use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BLACK, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_RANGE,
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
/// Longer neighbours get smaller letters.
const MOST_NEIGHBOUR_ROWS: u32 = 2;
/// Lines that are still too long with letters this small may have more rows.
const USUAL_SHRINK: f32 = 0.5;
const SMALLEST_SHRINK: f32 = 0.1;
/// What every graphics card for DirectX 12 can take, in pixels.
const LARGEST_SIDE: f64 = 8192.0;
/// The soft edge does not grow with very large letters, which need it less.
const WIDEST_EDGE: f64 = 44.0;

/// Sizes in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub width: u32,
    pub height: u32,
    /// Size of the letters in the middle.
    pub font: f32,
    /// Free space on every side.
    pub margin: u32,
    pub neighbours: bool,
    /// Lines that need more get smaller letters.
    pub rows: u32,
    /// The most the rows may take up from top to bottom.
    pub tallest: f32,
    /// Whether there is a soft edge around the letters.
    pub edge: bool,
}

impl Paper {
    /// The line being sung is never taller than `tallest`, or than its rows need.
    pub fn new(
        width: f64,
        font: f64,
        neighbours: bool,
        (rows, tallest): (u32, f64),
        edge: bool,
    ) -> Self {
        let tallest = tallest.min(f64::from(rows) * row(font));
        // Some letters reach a little beyond their place even without an edge.
        let margin = (font * if edge { 0.8 } else { 0.1 })
            .min(WIDEST_EDGE)
            .ceil();
        let around = if neighbours {
            Self::gap(font) + f64::from(MOST_NEIGHBOUR_ROWS) * row(font * f64::from(NEIGHBOUR_SIZE))
        } else {
            0.0
        };
        let height = 2.0 * (tallest / 2.0 + around + margin);
        Self {
            width: (width + 2.0 * margin).ceil().clamp(1.0, LARGEST_SIDE) as u32,
            height: height.ceil().clamp(1.0, LARGEST_SIDE) as u32,
            font: font as f32,
            margin: margin as u32,
            neighbours,
            rows,
            tallest: tallest as f32,
            edge,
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
    let tallest = f64::from(MOST_NEIGHBOUR_ROWS) * row(f64::from(small));
    let around = (MOST_NEIGHBOUR_ROWS, tallest as f32);
    let line = Block::new(
        writer,
        &verse.line,
        paper.font,
        DWRITE_FONT_WEIGHT_BLACK,
        width,
        (paper.rows, paper.tallest),
    )?;
    let before = Block::new(
        writer,
        &verse.before,
        small,
        DWRITE_FONT_WEIGHT_BOLD,
        width,
        around,
    )?;
    let after = Block::new(
        writer,
        &verse.after,
        small,
        DWRITE_FONT_WEIGHT_BOLD,
        width,
        around,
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
                let left = left + block.inset;
                canvas.text(layout, Vector2 { X: left, Y: top }, strength)?;
            }
        }
        Ok(())
    })?;
    Ok(Drawn {
        pixels: if paper.edge {
            with_edge(&text, paper.width, paper.margin)
        } else {
            text.iter().flat_map(|text| [*text, 0]).collect()
        },
        step: (line.height + before.height) / 2.0 + gap,
    })
}

struct Block {
    /// `None` if there is nothing to write.
    layout: Option<IDWriteTextLayout>,
    height: f32,
    /// Free space left and right of the layout.
    inset: f32,
}

impl Block {
    fn new(
        writer: &Writer,
        text: &str,
        font: f32,
        weight: DWRITE_FONT_WEIGHT,
        width: f32,
        (most_rows, tallest): (u32, f32),
    ) -> Result<Self, Error> {
        let text = tidy(text);
        if text.is_empty() {
            return Ok(Self {
                layout: None,
                inset: 0.0,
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
            let few_rows = metrics.lineCount <= most_rows || shrink <= USUAL_SHRINK;
            let fits = few_rows && widest_word <= width && metrics.height <= tallest;
            if fits || shrink <= SMALLEST_SHRINK {
                break metrics.height;
            }
            shrink -= 0.05;
            // SAFETY: as above.
            unsafe { layout.SetFontSize(font * shrink, everything)? };
        };
        let inset = (width - balance(&layout, width)?) / 2.0;
        Ok(Self {
            layout: Some(layout),
            height,
            inset,
        })
    }
}

/// Narrows the text as far as it goes without another row, so that no word is left alone in the
/// last one. Returns the new width.
fn balance(layout: &IDWriteTextLayout, width: f32) -> Result<f32, Error> {
    let rows = || {
        let mut metrics = Default::default();
        // SAFETY: a plain COM call on a live object with a valid out-parameter.
        unsafe { layout.GetMetrics(&mut metrics)? };
        Ok::<_, Error>(metrics.lineCount)
    };
    let wanted = rows()?;
    if wanted < 2 {
        return Ok(width);
    }
    // SAFETY: as above.
    let widest_word = unsafe { layout.DetermineMinWidth()? };
    let (mut too_narrow, mut enough) = (widest_word.min(width), width);
    while enough - too_narrow > 4.0 {
        let middle = (too_narrow + enough) / 2.0;
        // SAFETY: as above.
        unsafe { layout.SetMaxWidth(middle)? };
        if rows()? > wanted {
            too_narrow = middle;
        } else {
            enough = middle;
        }
    }
    // SAFETY: as above.
    unsafe { layout.SetMaxWidth(enough)? };
    Ok(enough)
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
        let paper = Paper::new(800.0, 36.0, true, (2, f64::MAX), true);
        let alone = drawn(&verse("", "a quiet lantern", ""), &paper);
        let (top, bottom) = rows(&paper, &alone).expect("text");
        assert!((top + bottom).abs_diff(paper.height as usize) < 20);
        let three = drawn(&verse("one", "a quiet lantern", "two"), &paper);
        let (higher, lower) = rows(&paper, &three).expect("text");
        assert!(higher < top - 20 && lower > bottom + 20);
    }

    #[test]
    fn the_neighbours_can_be_left_out() {
        let paper = Paper::new(800.0, 36.0, false, (2, f64::MAX), true);
        let words = drawn(&verse("one", "a quiet lantern", "two"), &paper);
        let alone = drawn(&verse("", "a quiet lantern", ""), &paper);
        assert!(words.pixels == alone.pixels);
    }

    #[test]
    fn a_step_leads_from_one_line_to_the_next() {
        let paper = Paper::new(800.0, 36.0, true, (2, f64::MAX), true);
        let step = drawn(&verse("one", "two", "three"), &paper).step;
        assert!((f64::from(step) - Paper::usual_reach(36.0, true)).abs() < 20.0);
    }

    #[test]
    fn long_lines_stay_on_the_paper() {
        let paper = Paper::new(500.0, 40.0, true, (2, f64::MAX), true);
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
        let paper = Paper::new(500.0, 40.0, true, (2, f64::MAX), true);
        assert!(
            drawn(&verse("", " ", ""), &paper)
                .pixels
                .iter()
                .all(|v| *v == 0)
        );
    }

    #[test]
    fn no_row_is_cut_off_however_long_the_line() {
        for (width, font, rows, tallest) in [
            (870.0, 350.0, 3, 1900.0),
            (800.0, 330.0, 2, 700.0),
            (1600.0, 456.0, 4, 1100.0),
            (300.0, 80.0, 3, 90.0),
        ] {
            let paper = Paper::new(width, font, false, (rows, tallest), false);
            for count in [1, 9, 40] {
                let long = "Hägar ".repeat(count);
                let drawn = drawn(&verse("", &long, ""), &paper);
                let row = paper.width as usize * 2;
                let letters = |pixels: &[u8]| pixels.iter().step_by(2).any(|value| *value > 60);
                let rows: Vec<bool> = drawn.pixels.chunks(row).map(letters).collect();
                assert!(!rows[0] && !rows[rows.len() - 1], "{width} {count}");
                assert!(rows.contains(&true), "{width} {count}");
            }
        }
    }

    /// `cargo test --release -p runout-scene time_to_draw -- --ignored --nocapture`
    #[test]
    #[ignore = "for measuring"]
    fn time_to_draw() {
        let writer = Writer::new().expect("writer");
        let verse = verse("a line before", "the line being sung now", "a line after");
        for (width, font, edge) in [(1600.0, 252.0, false), (1600.0, 252.0, true)] {
            let paper = Paper::new(width, font, false, (3, f64::MAX), edge);
            for _ in 0..3 {
                let start = std::time::Instant::now();
                draw(&writer, &verse, &paper).expect("drawn");
                println!("{}x{}: {:?}", paper.width, paper.height, start.elapsed());
            }
            let start = std::time::Instant::now();
            let text = vec![9; (paper.width * paper.height) as usize];
            with_edge(&text, paper.width, paper.margin);
            println!("  of which the edge {:?}", start.elapsed());
        }
    }
}
