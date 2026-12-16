//! Rows for the half-block canvas and its SGR run-length pass (gh #407 §4.2).

use super::*;

fn palette(index: u8) -> Rgb {
    const TABLE: [Rgb; 6] = [
        Rgb::new(0, 0, 0),
        Rgb::new(233, 137, 115),
        Rgb::new(141, 192, 122),
        Rgb::new(102, 194, 179),
        Rgb::new(121, 157, 207),
        Rgb::new(255, 255, 255),
    ];
    TABLE[usize::from(index) % TABLE.len()]
}

/// The before picture: a naive encoder emits both SGR channels before every
/// cell and closes both after it.
fn naive_row(cells: &[StyledCell]) -> String {
    let mut out = String::new();
    for cell in cells {
        if let Some(Rgb { r, g, b }) = cell.style.fg {
            let _ = write!(out, "\x1b[38;2;{r};{g};{b}m");
        }
        if let Some(Rgb { r, g, b }) = cell.style.bg {
            let _ = write!(out, "\x1b[48;2;{r};{g};{b}m");
        }
        out.push(cell.glyph);
        if cell.style.fg.is_some() {
            out.push_str("\x1b[39m");
        }
        if cell.style.bg.is_some() {
            out.push_str("\x1b[49m");
        }
    }
    out
}

/// Decode a scanline back into its styled cells by replaying its SGR state.
/// This is the fidelity oracle: the bytes may differ, the cells may not.
fn parse_cells(row: &str) -> Vec<StyledCell> {
    let chars: Vec<char> = row.chars().collect();
    let mut cells = Vec::new();
    let mut fg: Option<Rgb> = None;
    let mut bg: Option<Rgb> = None;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\x1b' {
            assert_eq!(chars.get(i + 1), Some(&'['), "SGR opener in {row:?}");
            let mut j = i + 2;
            let mut params = String::new();
            while j < chars.len() && chars[j] != 'm' {
                params.push(chars[j]);
                j += 1;
            }
            assert_eq!(chars.get(j), Some(&'m'), "SGR must close in {row:?}");
            let nums: Vec<u32> = params
                .split(';')
                .map(|part| part.parse::<u32>().expect("numeric SGR"))
                .collect();
            match nums.as_slice() {
                [38, 2, r, g, b] => {
                    fg = Some(Rgb::new(*r as u8, *g as u8, *b as u8));
                }
                [48, 2, r, g, b] => {
                    bg = Some(Rgb::new(*r as u8, *g as u8, *b as u8));
                }
                [39] => fg = None,
                [49] => bg = None,
                other => panic!("unexpected SGR {other:?} in {row:?}"),
            }
            i = j + 1;
        } else {
            cells.push(StyledCell {
                glyph: chars[i],
                style: CellStyle { fg, bg },
            });
            i += 1;
        }
    }
    cells
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

// Verifies: gh #407 §4.2 - adjacent cells with the same style emit one SGR
// sequence per channel, not one per cell, and the byte count is bounded well
// below the naive per-cell encoding.
#[test]
fn adjacent_cells_with_the_same_style_emit_one_sgr_sequence() {
    let colour = Rgb::new(12, 34, 56);
    let cells: Vec<StyledCell> = (0..24)
        .map(|_| StyledCell {
            glyph: '▀',
            style: CellStyle {
                fg: Some(colour),
                bg: Some(colour),
            },
        })
        .collect();
    let encoded = encode_styled_row(&cells);
    assert_eq!(
        count(&encoded, "\x1b[38;2;12;34;56m"),
        1,
        "one foreground sequence for the whole run: {encoded:?}"
    );
    assert_eq!(
        count(&encoded, "\x1b[48;2;12;34;56m"),
        1,
        "one background sequence for the whole run: {encoded:?}"
    );
    assert_eq!(
        count(&encoded, "▀"),
        24,
        "every cell still paints its glyph"
    );

    let before = naive_row(&cells);
    assert!(
        encoded.len() * 4 <= before.len(),
        "RLE must be at least 4x smaller on a uniform run ({} vs {})",
        encoded.len(),
        before.len()
    );
    assert_eq!(
        parse_cells(&encoded),
        cells,
        "the styled cells are unchanged"
    );

    // The half-block canvas uses the same pass: a uniform frame row emits one
    // foreground and one background sequence.
    let canvas = HalfBlockCanvas::from_fn(20, 1, |_, _| colour);
    let row = canvas.render_row(0);
    assert_eq!(count(&row, "\x1b[38;2;12;34;56m"), 1);
    assert_eq!(count(&row, "\x1b[48;2;12;34;56m"), 1);
    assert_eq!(canvas.cells(0).len(), 20);
    assert_eq!(parse_cells(&row), canvas.cells(0));
}

// Verifies: gh #407 §4.2 - the dedup promise is fidelity: arbitrary scanlines
// decode to exactly the same styled cells as the naive per-cell encoder, while
// never costing more bytes.
fn check_same_cells_fewer_or_equal_bytes(picks: &[(u8, u8)]) {
    let cells: Vec<StyledCell> = picks
        .iter()
        .map(|(fg, bg)| StyledCell {
            glyph: '▀',
            style: CellStyle {
                fg: Some(palette(*fg)),
                bg: Some(palette(*bg)),
            },
        })
        .collect();
    let before = naive_row(&cells);
    let after = encode_styled_row(&cells);
    assert_eq!(parse_cells(&after), cells, "dedup changed the styled cells");
    assert_eq!(parse_cells(&before), cells, "naive baseline is sane");
    assert!(
        after.len() <= before.len(),
        "dedup {} must not exceed naive {}",
        after.len(),
        before.len()
    );
}

#[test]
fn the_dedup_does_not_change_the_styled_cells() {
    check_same_cells_fewer_or_equal_bytes(&[(1, 2), (1, 2), (1, 2), (3, 4), (5, 1)]);
    check_same_cells_fewer_or_equal_bytes(&[(2, 4), (2, 5), (2, 4), (2, 4)]);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    #[test]
    fn property_same_cells_fewer_or_equal_bytes(
        picks in proptest::collection::vec((0u8..6, 0u8..6), 1..=48)
    ) {
        check_same_cells_fewer_or_equal_bytes(&picks);
    }
}

// Verifies: gh #407 §4.2 - the byte reduction is measured and reported on a
// representative animated half-block frame (80x24, 8-cell colour bands with a
// 3-cell glint sweep). The exact numbers are printed so the report can quote
// the same frame the assertion checks.
#[test]
fn the_sgr_dedup_measurement_is_reported() {
    let canvas = HalfBlockCanvas::from_fn(80, 24, |x, y| {
        let band = u8::try_from((u32::from(x) / 8 + u32::from(y) / 16) % 6).unwrap_or(0);
        let base = palette(band);
        if (35..38).contains(&x) {
            // The glint: a brighter 3-cell highlight column.
            Rgb::new(
                base.r.saturating_add(24),
                base.g.saturating_add(24),
                base.b.saturating_add(24),
            )
        } else {
            base
        }
    });
    let rows = canvas.render();
    assert_eq!(rows.len(), 24);
    assert!(rows.iter().all(|row| count(row, "▀") == 80));

    let mut naive_bytes = 0usize;
    let mut dedup_bytes = 0usize;
    for row in 0..24u16 {
        naive_bytes += naive_row(&canvas.cells(row)).len();
        dedup_bytes += canvas.render_row(row).len();
    }
    let saved_pct = 100 - (dedup_bytes * 100 / naive_bytes);
    eprintln!(
        "SGR dedup 80x24 half-block frame: naive {naive_bytes} bytes -> dedup {dedup_bytes} bytes (-{saved_pct}%)"
    );
    assert!(
        dedup_bytes < naive_bytes,
        "the dedup must reduce bytes ({dedup_bytes} vs {naive_bytes})"
    );
    assert!(
        dedup_bytes * 2 <= naive_bytes,
        "the representative frame must at least halve ({dedup_bytes} vs {naive_bytes})"
    );
}
