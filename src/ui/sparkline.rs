//! High-resolution TrueColor Braille micro-line chart renderer (`2x4` subpixels/cell).
//!
//! Renders right-aligned, connected time-series polylines for GPU temperature
//! and power history across 1-row (4 vertical dot levels) or 2-row (8 vertical
//! dot levels) terminal regions with per-column thermal/power coloring.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

/// Braille dot bitmasks indexed by `[col (0..2)][row (0..4)]` (top to bottom).
const BRAILLE_BITS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

/// Rasterized Braille micro-line chart cell.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BrailleCell {
    pub ch: char,
    pub fg: Color,
}

/// Rasterize one primary series (and optional dimmer secondary series) into a
/// `height x width` matrix of colored Braille characters.
///
/// - Samples are right-aligned so the newest measurement enters from the right edge.
/// - Consecutive samples are bridged vertically so steep spikes stay visually connected.
/// - Empty background cells use faint baseline guides (`baseline_color`) when empty.
#[allow(clippy::too_many_arguments)]
pub fn rasterize_braille_line<F>(
    primary: &[Option<f32>],
    secondary: Option<&[Option<f32>]>,
    width: usize,
    height: usize,
    min_val: f32,
    max_val: f32,
    baseline_color: Color,
    secondary_color: Color,
    primary_color_fn: F,
) -> Vec<Vec<BrailleCell>>
where
    F: Fn(f32) -> Color,
{
    if width == 0 || height == 0 {
        return Vec::new();
    }

    let pw = width * 2;
    let ph = height * 4;
    let span = (max_val - min_val).max(1e-3);
    let total_cells = width * height;

    let mut primary_masks = vec![0_u8; total_cells];
    let mut secondary_masks = vec![0_u8; total_cells];
    let mut cell_peak: Vec<Option<f32>> = vec![None; total_cells];

    let map_y = |v: f32| -> usize {
        let norm = ((v - min_val) / span).clamp(0.0, 1.0);
        // Row 0 is top, row (ph - 1) is bottom.
        let inv = 1.0 - norm;
        ((inv * ((ph - 1) as f32)).round() as usize).min(ph - 1)
    };

    // Plot secondary trace first (e.g. Edge temp beneath Junction temp).
    if let Some(sec) = secondary {
        plot_series(sec, pw, &map_y, |px, py, _val| {
            let idx = (py / 4) * width + (px / 2);
            secondary_masks[idx] |= BRAILLE_BITS[px % 2][py % 4];
        });
    }

    // Plot primary trace (e.g. Junction temp or Power W) and track peak value per cell.
    plot_series(primary, pw, &map_y, |px, py, val| {
        let idx = (py / 4) * width + (px / 2);
        primary_masks[idx] |= BRAILLE_BITS[px % 2][py % 4];
        cell_peak[idx] = Some(cell_peak[idx].map(|prev| prev.max(val)).unwrap_or(val));
    });

    let mut rows = Vec::with_capacity(height);
    for r in 0..height {
        let mut row = Vec::with_capacity(width);
        let row_offset = r * width;
        for c in 0..width {
            let idx = row_offset + c;
            let pm = primary_masks[idx];
            let sm = secondary_masks[idx];
            let combined = pm | sm;

            if combined != 0 {
                let ch = char::from_u32(0x2800 + u32::from(combined)).unwrap_or(' ');
                let fg = if let Some(val) = cell_peak[idx] {
                    primary_color_fn(val)
                } else {
                    secondary_color
                };
                row.push(BrailleCell { ch, fg });
            } else if r == height - 1 {
                // Subtle bottom baseline dots so the empty time axis reads like an oscilloscope.
                row.push(BrailleCell {
                    ch: '⣀',
                    fg: baseline_color,
                });
            } else {
                row.push(BrailleCell {
                    ch: ' ',
                    fg: baseline_color,
                });
            }
        }
        rows.push(row);
    }

    rows
}

fn plot_series<M, P>(series: &[Option<f32>], pw: usize, map_y: &M, mut put: P)
where
    M: Fn(f32) -> usize,
    P: FnMut(usize, usize, f32),
{
    if series.is_empty() || pw == 0 {
        return;
    }

    let count = series.len().min(pw);
    let slice = &series[series.len() - count..];
    let x_offset = pw - count;

    let mut prev_y: Option<usize> = None;

    for (i, sample) in slice.iter().enumerate() {
        let px = x_offset + i;
        let Some(val) = *sample else {
            prev_y = None;
            continue;
        };
        let py = map_y(val);

        if let Some(y0) = prev_y {
            let (lo, hi) = if y0 <= py { (y0, py) } else { (py, y0) };
            for y in lo..=hi {
                put(px, y, val);
            }
        } else {
            put(px, py, val);
        }

        prev_y = Some(py);
    }
}

/// Directly paint a rasterized Braille micro-line chart into a `ratatui` Buffer.
#[allow(clippy::too_many_arguments)]
pub fn render_braille_line_chart<F>(
    area: Rect,
    buf: &mut Buffer,
    bg: Color,
    primary: &[Option<f32>],
    secondary: Option<&[Option<f32>]>,
    min_val: f32,
    max_val: f32,
    baseline_color: Color,
    secondary_color: Color,
    primary_color_fn: F,
) where
    F: Fn(f32) -> Color,
{
    if area.width == 0 || area.height == 0 {
        return;
    }

    let grid = rasterize_braille_line(
        primary,
        secondary,
        usize::from(area.width),
        usize::from(area.height),
        min_val,
        max_val,
        baseline_color,
        secondary_color,
        primary_color_fn,
    );

    for (dy, row) in grid.iter().enumerate() {
        let y = area.y + (dy as u16);
        for (dx, cell) in row.iter().enumerate() {
            let x = area.x + (dx as u16);
            let target = &mut buf[(x, y)];
            target.set_char(cell.ch);
            target.set_style(Style::default().fg(cell.fg).bg(bg));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braille_line_right_aligns_and_bridges_vertical_spikes() {
        // width=6 => 12 subpixel columns (0..12).
        // 4 samples land at px=8 (cell 4 L), px=9 (cell 4 R: spike!), px=10..11 (cell 5 plateau).
        let series = vec![Some(20.0), Some(100.0), Some(100.0), Some(100.0)];
        let grid = rasterize_braille_line(
            &series,
            None,
            6,
            2,
            0.0,
            100.0,
            Color::DarkGray,
            Color::Blue,
            |v| if v > 80.0 { Color::Red } else { Color::Cyan },
        );
        assert_eq!(grid.len(), 2);
        assert_eq!(grid[0].len(), 6);

        // Leftmost columns are empty (baseline on bottom row, space on top row).
        assert_eq!(grid[0][0].ch, ' ');
        assert_eq!(grid[1][0].ch, '⣀');

        // Rightmost column holds high-value plateau at the top row colored Red.
        assert_ne!(grid[0][5].ch, ' ');
        assert_eq!(grid[0][5].fg, Color::Red);

        // Transition column (cell 4, px=8->9) bridges vertically across both rows.
        assert_ne!(grid[0][4].ch, ' ');
        assert_ne!(grid[1][4].ch, ' ');
    }
}
