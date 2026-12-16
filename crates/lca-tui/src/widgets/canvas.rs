//! A 24-bit half-block canvas with run-length-deduplicated SGR per scanline
//! (gh #407 §4.2, pi's `doom-component.ts` / study `f1-05`).
//!
//! # Why half blocks
//!
//! A terminal cell is about twice as tall as it is wide. Packing two vertical
//! pixels into one `▀` (`U+2580`) cell - foreground for the top pixel,
//! background for the bottom - doubles vertical resolution and makes square
//! pixels. The encoder also works for any styled row ([`encode_styled_row`](crate::widgets::canvas::encode_styled_row)),
//! which is where the byte promise lives.
//!
//! # The SGR run pass
//!
//! A naive truecolour scanline emits two `\x1b[38;2;r;g;b` / `\x1b[48;2;r;g;b`
//! sequences per cell and closes both: ~45 bytes of escape around 3 bytes of
//! glyph. Real frames have runs - adjacent cells share the top colour, the
//! bottom colour, or both - so the encoder tracks the previous cell's two
//! colours and emits a channel's SGR **only when that channel changes**.
//! Closing is channel-scoped (`39`/`49`), matching the theme rule that a
//! widget closes only the channels it opened.
//!
//! The contract is fidelity plus bytes: [`encode_styled_row`](crate::widgets::canvas::encode_styled_row) must paint the
//! exact same styled cells as the naive per-cell encoder (pinned by the
//! `proptest` fidelity corpus), while using fewer bytes on a representative
//! 80x24 frame (pinned by `the_sgr_dedup_measurement_is_reported`).

use std::fmt::Write as _;

/// A 24-bit RGB pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

impl Rgb {
    /// Construct a pixel.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Rgb { r, g, b }
    }
}

/// The two channels a cell can paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellStyle {
    /// Foreground colour, when painted.
    pub fg: Option<Rgb>,
    /// Background colour, when painted.
    pub bg: Option<Rgb>,
}

/// One glyph and its style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyledCell {
    /// The glyph (one terminal cell; the half-block canvas uses `▀`).
    pub glyph: char,
    /// Its foreground/background.
    pub style: CellStyle,
}

/// Append one channel's truecolour SGR.
fn push_channel(out: &mut String, background: bool, rgb: Rgb) {
    let (r, g, b) = (rgb.r, rgb.g, rgb.b);
    let lead = if background { 48 } else { 38 };
    // Writing to a String cannot fail, but `write!` keeps this allocation-free
    // relative to `format!`.
    let _ = write!(out, "\x1b[{lead};2;{r};{g};{b}m");
}

/// Append one channel's scoped close.
fn push_close(out: &mut String, background: bool) {
    out.push_str(if background { "\x1b[49m" } else { "\x1b[39m" });
}

/// Encode one scanline with run-length SGR dedup per channel.
///
/// Adjacent cells with the same foreground emit one `38;2;…` sequence; the
/// same for the background (`48;2;…`). The row closes only the channels it
/// opened, and its styled cells are identical to the naive per-cell encoding.
#[must_use]
pub fn encode_styled_row(cells: &[StyledCell]) -> String {
    let mut out = String::new();
    let mut fg: Option<Rgb> = None;
    let mut bg: Option<Rgb> = None;
    for cell in cells {
        if cell.style.fg != fg {
            match cell.style.fg {
                Some(rgb) => push_channel(&mut out, false, rgb),
                None => push_close(&mut out, false),
            }
            fg = cell.style.fg;
        }
        if cell.style.bg != bg {
            match cell.style.bg {
                Some(rgb) => push_channel(&mut out, true, rgb),
                None => push_close(&mut out, true),
            }
            bg = cell.style.bg;
        }
        out.push(cell.glyph);
    }
    if fg.is_some() {
        push_close(&mut out, false);
    }
    if bg.is_some() {
        push_close(&mut out, true);
    }
    out
}

/// A canvas of 24-bit pixels rendered as half-block cells.
///
/// The pixel grid is `width` wide and `rows * 2` tall: row `r` pairs pixel
/// lines `2r` and `2r + 1` into one terminal row of `▀` cells. Unpainted pixels
/// start black, so every cell has a concrete fg/bg and the encoder's dedup has
/// something to run on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfBlockCanvas {
    width: u16,
    rows: u16,
    pixels: Vec<Rgb>,
}

impl HalfBlockCanvas {
    /// A black canvas of `width` columns and `rows` terminal rows.
    #[must_use]
    pub fn new(width: u16, rows: u16) -> Self {
        HalfBlockCanvas {
            width,
            rows,
            pixels: vec![Rgb::new(0, 0, 0); usize::from(width) * usize::from(rows) * 2],
        }
    }

    /// Build a canvas from a pixel function `(x, y)` where `y` is in pixel
    /// rows (`0..rows * 2`).
    #[must_use]
    pub fn from_fn(width: u16, rows: u16, mut pixel: impl FnMut(u16, u16) -> Rgb) -> Self {
        let mut pixels = Vec::with_capacity(usize::from(width) * usize::from(rows) * 2);
        for y in 0..u32::from(rows) * 2 {
            for x in 0..u32::from(width) {
                pixels.push(pixel(x as u16, y as u16));
            }
        }
        HalfBlockCanvas {
            width,
            rows,
            pixels,
        }
    }

    /// Width in terminal columns.
    #[must_use]
    pub fn width(&self) -> u16 {
        self.width
    }

    /// Height in terminal rows.
    #[must_use]
    pub fn rows(&self) -> u16 {
        self.rows
    }

    /// Set one pixel; out-of-range coordinates are ignored (a widget clip,
    /// not a panic).
    pub fn set_pixel(&mut self, x: u16, y: u16, colour: Rgb) {
        if x >= self.width || y >= self.rows.saturating_mul(2) {
            return;
        }
        let index = usize::from(y) * usize::from(self.width) + usize::from(x);
        if let Some(slot) = self.pixels.get_mut(index) {
            *slot = colour;
        }
    }

    /// The pixel at `(x, y)`, if in range.
    #[must_use]
    pub fn pixel(&self, x: u16, y: u16) -> Option<Rgb> {
        if x >= self.width || y >= self.rows.saturating_mul(2) {
            return None;
        }
        self.pixels
            .get(usize::from(y) * usize::from(self.width) + usize::from(x))
            .copied()
    }

    /// One terminal row's styled cells: the top pixel is the glyph's
    /// foreground, the bottom pixel its background.
    #[must_use]
    pub fn cells(&self, row: u16) -> Vec<StyledCell> {
        if row >= self.rows {
            return Vec::new();
        }
        let top = row * 2;
        (0..self.width)
            .map(|x| StyledCell {
                glyph: '▀',
                style: CellStyle {
                    fg: self.pixel(x, top),
                    bg: self.pixel(x, top + 1),
                },
            })
            .collect()
    }

    /// Encode one terminal row with the RLE SGR pass.
    #[must_use]
    pub fn render_row(&self, row: u16) -> String {
        encode_styled_row(&self.cells(row))
    }

    /// Every terminal row, in order.
    #[must_use]
    pub fn render(&self) -> Vec<String> {
        (0..self.rows).map(|row| self.render_row(row)).collect()
    }
}

#[cfg(test)]
#[path = "canvas_tests.rs"]
mod tests;
