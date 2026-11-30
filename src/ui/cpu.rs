//! Compact Workstation CPU & RAM Command Deck with a high-density Braille
//! physical-core / SMT-pair utilization matrix scaling seamlessly from
//! 8 threads up to 256+ thread Threadripper / EPYC workstations.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};
use ratatui::Frame;

use crate::collector::cpu::{CoreLoad, CpuSnapshot};
use crate::state::CpuHistory;
use crate::ui::format::pad_x;
use crate::ui::sparkline::render_braille_line_chart;
use crate::ui::theme::Theme;

/// Braille vertical fill masks (from bottom upward, 0..=4 dots) for left & right sub-columns.
const LEFT_BAR_4: [u8; 5] = [0x00, 0x40, 0x44, 0x46, 0x47];
const RIGHT_BAR_4: [u8; 5] = [0x00, 0x80, 0xA0, 0xB0, 0xB8];

/// Active layout strategy chosen for the Braille core matrix.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CoreMatrixMode {
    /// 2 terminal cols per physical core, 2 rows tall (8 vertical dot levels per thread).
    WidePairs,
    /// 1 terminal col per physical core (L=SMT0, R=SMT1), 2 rows tall (8 vertical levels).
    CompactPairs,
    /// Stacked 2 rows × 1 col per core (4 vertical levels per thread) -> up to 2*width cores!
    StackedDense,
    /// Peak-preserving bucket aggregation for extreme core counts on narrow terminals.
    PeakBuckets,
}

/// Render the full-width 4-row Workstation CPU & RAM Command Deck.
pub fn render_cpu_deck(
    frame: &mut Frame<'_>,
    area: Rect,
    cpu: &CpuSnapshot,
    history: &CpuHistory,
    theme: &Theme,
) {
    if area.width < 24 || area.height < 4 {
        return;
    }

    let left_title = if area.width >= 74 {
        format!(
            " CPU | {} | {}C/{}T ",
            cpu.model_name, cpu.physical_cores, cpu.logical_threads
        )
    } else {
        format!(" CPU | {}C/{}T ", cpu.physical_cores, cpu.logical_threads)
    };

    let mut right_parts = Vec::with_capacity(3);
    if let Some(t) = cpu.temp_c {
        right_parts.push(format!("{t:.1}°C"));
    }
    if let Some(w) = cpu.power_watts {
        right_parts.push(format!("{w:.0}W"));
    }
    if let Some(ghz) = cpu.freq_ghz {
        right_parts.push(format!("{ghz:.2} GHz"));
    }
    let right_title = if right_parts.is_empty() {
        String::new()
    } else {
        format!(" {} ", right_parts.join(" · "))
    };

    let (l1, l5, l15) = cpu.load_avg;
    let bottom_right = if area.width >= 110 {
        format!(
            " Sys {:.0}% · IO {:.0}% · Load {l1:.2} {l5:.2} {l15:.2} ",
            cpu.sys_percent, cpu.iowait_percent
        )
    } else {
        format!(" Load {l1:.2} {l5:.2} {l15:.2} ")
    };

    let ccd_note = if !cpu.ccd_temps_c.is_empty() && area.width >= 96 {
        let temps: Vec<String> = cpu
            .ccd_temps_c
            .iter()
            .enumerate()
            .take(4)
            .map(|(i, t)| format!("CCD{i}:{t:.0}°"))
            .collect();
        format!(" {} · L/R=SMT ", temps.join(" "))
    } else {
        " L/R=SMT · 8C/CCD ".to_string()
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.border).bg(theme.panel_bg))
        .style(Style::default().bg(theme.panel_bg))
        .title(Line::from(Span::styled(
            left_title,
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        )))
        .title_top(
            Line::from(Span::styled(
                right_title,
                Style::default()
                    .fg(cpu
                        .temp_c
                        .map(|t| theme.temp_color(t))
                        .unwrap_or(theme.accent))
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        )
        .title_bottom(
            Line::from(Span::styled(
                ccd_note,
                Style::default().fg(theme.text_muted),
            ))
            .left_aligned(),
        )
        .title_bottom(
            Line::from(Span::styled(
                bottom_right,
                Style::default().fg(theme.text_muted),
            ))
            .right_aligned(),
        );

    let inner = block.inner(area);
    block.render(area, frame.buffer_mut());

    if inner.width < 20 || inner.height < 2 {
        return;
    }

    // 3-zone split: [Left Summary] │ [Center Braille Core Matrix] │ [Right Temp & Power Trends]
    let show_trends = inner.width >= 78;
    let left_w: u16 = if inner.width >= 115 {
        28
    } else if inner.width >= 78 {
        24
    } else {
        22.min(inner.width / 2)
    };
    let right_w: u16 = if show_trends {
        if inner.width >= 140 {
            34
        } else {
            26
        }
    } else {
        0
    };

    let left_rect = pad_x(Rect::new(inner.x, inner.y, left_w, inner.height), 1);
    let sep1_x = inner.x + left_w;

    render_left_summary(frame, left_rect, cpu, theme);

    let buf = frame.buffer_mut();
    draw_vsep(buf, sep1_x, inner.y, inner.height, theme);

    let center_x = sep1_x + 1;
    let center_w = if show_trends {
        inner.width.saturating_sub(left_w + 1 + 1 + right_w)
    } else {
        inner.width.saturating_sub(left_w + 1)
    };

    if center_w >= 4 {
        let center_rect = pad_x(Rect::new(center_x, inner.y, center_w, inner.height), 1);
        render_many_core_braille_matrix(center_rect, frame.buffer_mut(), &cpu.core_loads, theme);
    }

    if show_trends && right_w >= 14 {
        let sep2_x = inner.x + inner.width - right_w - 1;
        draw_vsep(frame.buffer_mut(), sep2_x, inner.y, inner.height, theme);
        let right_rect = pad_x(Rect::new(sep2_x + 1, inner.y, right_w, inner.height), 1);
        render_cpu_trends(frame, right_rect, cpu, history, theme);
    }
}

fn render_left_summary(frame: &mut Frame<'_>, area: Rect, cpu: &CpuSnapshot, theme: &Theme) {
    let w = area.width;
    let bar_w = usize::from(w.saturating_sub(11)).clamp(4, 16);

    // Row 0: CPU overall load % + bar
    let cpu_pct = cpu.total_busy_percent.clamp(0.0, 100.0);
    let cpu_color = theme
        .core_color(cpu_pct.round() as u8, cpu.temp_c, 0.0)
        .to_color();
    let row0 = Line::from(vec![
        Span::styled("CPU ", Style::default().fg(theme.text_muted)),
        Span::styled(
            format!("{cpu_pct:>3.0}% "),
            Style::default().fg(cpu_color).add_modifier(Modifier::BOLD),
        ),
        bar_filled(f64::from(cpu_pct) / 100.0, bar_w, cpu_color),
        bar_track(f64::from(cpu_pct) / 100.0, bar_w, theme.gauge_track),
    ]);
    frame.render_widget(
        Paragraph::new(row0).style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x, area.y, w, 1),
    );

    // Row 1: RAM used / total GiB + bar
    let mem_pct = cpu.mem_percent();
    let mem_color = if mem_pct >= 90.0 {
        theme.core_heavy_high.to_color()
    } else if mem_pct >= 70.0 {
        theme.core_heavy_low.to_color()
    } else {
        theme.accent
    };
    let ram_label = format!("{:.0}/{:.0}G ", cpu.mem_used_gib(), cpu.mem_total_gib());
    let ram_bar_w = usize::from(w)
        .saturating_sub(4 + ram_label.len())
        .clamp(3, 14);
    let row1 = Line::from(vec![
        Span::styled("RAM ", Style::default().fg(theme.text_muted)),
        Span::styled(
            ram_label,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        bar_filled(mem_pct / 100.0, ram_bar_w, mem_color),
        bar_track(mem_pct / 100.0, ram_bar_w, theme.gauge_track),
    ]);
    frame.render_widget(
        Paragraph::new(row1).style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x, area.y + 1, w, 1),
    );
}

/// Select the optimal Braille core-matrix layout mode for `core_count` physical cores
/// inside `avail_cols` columns.
pub fn select_core_matrix_mode(core_count: usize, avail_cols: usize) -> CoreMatrixMode {
    if core_count == 0 || avail_cols == 0 {
        return CoreMatrixMode::CompactPairs;
    }
    let ccd_gaps = core_count.saturating_sub(1) / 8;
    // Wide mode: 2 cols per core when there's plenty of horizontal breathing room (e.g. 16C/32T).
    if core_count * 2 + ccd_gaps <= avail_cols && core_count <= 24 {
        CoreMatrixMode::WidePairs
    } else if core_count <= avail_cols {
        // 1 col per physical core (L=SMT0, R=SMT1), 2 rows tall = 8 vertical dot levels!
        // Handles 32C/64T and 64C/128T natively at full 8-level resolution!
        CoreMatrixMode::CompactPairs
    } else if core_count <= avail_cols * 2 {
        // Stacked 2 rows × 1 col per core (4 vertical levels per thread) -> up to 256 threads in 64 cols!
        CoreMatrixMode::StackedDense
    } else {
        // Peak-preserving aggregation for extreme core counts on narrow terminals.
        CoreMatrixMode::PeakBuckets
    }
}

/// Paint the Braille many-core physical-core / SMT matrix centered inside `area`.
pub fn render_many_core_braille_matrix(
    area: Rect,
    buf: &mut Buffer,
    cores: &[CoreLoad],
    theme: &Theme,
) {
    if area.width == 0 || area.height < 2 || cores.is_empty() {
        return;
    }

    let avail = usize::from(area.width);
    let n = cores.len();
    let mode = select_core_matrix_mode(n, avail);

    match mode {
        CoreMatrixMode::WidePairs => {
            let ccd_gaps = n.saturating_sub(1) / 8;
            let total_w = n * 2 + ccd_gaps;
            let start_x = area.x + ((avail.saturating_sub(total_w)) / 2) as u16;
            let mut x = start_x;
            for (i, core) in cores.iter().enumerate() {
                if i > 0 && i % 8 == 0 {
                    draw_ccd_divider(buf, x, area.y, 2, theme);
                    x += 1;
                }
                let p = core.primary_pct;
                let s = core.sibling_pct.unwrap_or(p);
                let col_p = load_color(p, theme);
                let col_s = load_color(s, theme);
                paint_2row_braille_pair(buf, x, area.y, p, p, col_p, theme);
                paint_2row_braille_pair(buf, x + 1, area.y, s, s, col_s, theme);
                x += 2;
            }
        }
        CoreMatrixMode::CompactPairs => {
            let ccd_gaps = n.saturating_sub(1) / 8;
            let use_gaps = n + ccd_gaps <= avail;
            let total_w = if use_gaps { n + ccd_gaps } else { n };
            let start_x = area.x + ((avail.saturating_sub(total_w)) / 2) as u16;
            let mut x = start_x;
            for (i, core) in cores.iter().enumerate() {
                if use_gaps && i > 0 && i % 8 == 0 {
                    draw_ccd_divider(buf, x, area.y, 2, theme);
                    x += 1;
                }
                let p = core.primary_pct;
                let s = core.sibling_pct.unwrap_or(p);
                let fg = load_color(core.peak_pct, theme);
                paint_2row_braille_pair(buf, x, area.y, p, s, fg, theme);
                x += 1;
            }
        }
        CoreMatrixMode::StackedDense => {
            let half = n.div_ceil(2);
            let ccd_gaps = half.saturating_sub(1) / 8;
            let use_gaps = half + ccd_gaps <= avail;
            let total_w = if use_gaps { half + ccd_gaps } else { half };
            let start_x = area.x + ((avail.saturating_sub(total_w)) / 2) as u16;

            for (row_idx, chunk) in [0..half, half..n].into_iter().enumerate() {
                let y = area.y + (row_idx as u16);
                let mut x = start_x;
                for (local_i, core_idx) in chunk.enumerate() {
                    if use_gaps && local_i > 0 && local_i % 8 == 0 {
                        draw_ccd_divider(buf, x, y, 1, theme);
                        x += 1;
                    }
                    let core = cores[core_idx];
                    let p = core.primary_pct;
                    let s = core.sibling_pct.unwrap_or(p);
                    let fg = load_color(core.peak_pct, theme);
                    paint_1row_braille_pair(buf, x, y, p, s, fg, theme);
                    x += 1;
                }
            }
        }
        CoreMatrixMode::PeakBuckets => {
            let buckets = avail * 2;
            for b in 0..buckets {
                let start = (b * n) / buckets;
                let end = (((b + 1) * n) / buckets).max(start + 1).min(n);
                let mut max_p = 0.0_f32;
                let mut max_s = 0.0_f32;
                let mut max_peak = 0.0_f32;
                for core in &cores[start..end] {
                    max_p = max_p.max(core.primary_pct);
                    max_s = max_s.max(core.sibling_pct.unwrap_or(core.primary_pct));
                    max_peak = max_peak.max(core.peak_pct);
                }
                let row = (b / avail) as u16;
                let col = (b % avail) as u16;
                let fg = load_color(max_peak, theme);
                paint_1row_braille_pair(buf, area.x + col, area.y + row, max_p, max_s, fg, theme);
            }
        }
    }
}

/// Paint one 2-row tall (8 vertical dot levels) Braille column pair: Left=SMT0, Right=SMT1.
fn paint_2row_braille_pair(
    buf: &mut Buffer,
    x: u16,
    y_top: u16,
    left_pct: f32,
    right_pct: f32,
    fg: Color,
    theme: &Theme,
) {
    let l_dots = pct_to_dots_8(left_pct);
    let r_dots = pct_to_dots_8(right_pct);

    let l_bot = l_dots.min(4);
    let r_bot = r_dots.min(4);
    let l_top = l_dots.saturating_sub(4);
    let r_top = r_dots.saturating_sub(4);

    let top_mask = LEFT_BAR_4[l_top] | RIGHT_BAR_4[r_top];
    let bot_mask = LEFT_BAR_4[l_bot] | RIGHT_BAR_4[r_bot];

    let top_cell = &mut buf[(x, y_top)];
    if top_mask != 0 {
        top_cell.set_char(char::from_u32(0x2800 + u32::from(top_mask)).unwrap_or(' '));
        top_cell.set_style(Style::default().fg(fg).bg(theme.panel_bg));
    } else {
        top_cell.set_char(' ');
        top_cell.set_style(Style::default().bg(theme.panel_bg));
    }

    let bot_cell = &mut buf[(x, y_top + 1)];
    if bot_mask != 0 {
        bot_cell.set_char(char::from_u32(0x2800 + u32::from(bot_mask)).unwrap_or(' '));
        bot_cell.set_style(Style::default().fg(fg).bg(theme.panel_bg));
    } else {
        // Subtle idle baseline dots so the physical core grid always looks structured.
        bot_cell.set_char('⣀');
        bot_cell.set_style(Style::default().fg(theme.gauge_track).bg(theme.panel_bg));
    }
}

/// Paint one 1-row tall (4 vertical dot levels) Braille column pair: Left=SMT0, Right=SMT1.
fn paint_1row_braille_pair(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    left_pct: f32,
    right_pct: f32,
    fg: Color,
    theme: &Theme,
) {
    let l_dots = pct_to_dots_4(left_pct);
    let r_dots = pct_to_dots_4(right_pct);
    let mask = LEFT_BAR_4[l_dots] | RIGHT_BAR_4[r_dots];

    let cell = &mut buf[(x, y)];
    if mask != 0 {
        cell.set_char(char::from_u32(0x2800 + u32::from(mask)).unwrap_or(' '));
        cell.set_style(Style::default().fg(fg).bg(theme.panel_bg));
    } else {
        cell.set_char('⣀');
        cell.set_style(Style::default().fg(theme.gauge_track).bg(theme.panel_bg));
    }
}

fn render_cpu_trends(
    frame: &mut Frame<'_>,
    area: Rect,
    cpu: &CpuSnapshot,
    history: &CpuHistory,
    theme: &Theme,
) {
    let w = area.width;
    let lbl_w: u16 = 2;
    let val_w: u16 = 6;
    let chart_w = w.saturating_sub(lbl_w + val_w);
    if chart_w < 4 {
        return;
    }

    let max_pts = usize::from(chart_w) * 2;

    // Row 0: CPU Temperature Braille micro-line chart
    let temp_series = history.recent_series(max_pts, |s| s.temp_c);
    let temp_peak = history.peak(|s| s.temp_c).or(cpu.temp_c).unwrap_or(70.0);
    let t_str = cpu
        .temp_c
        .map(|t| format!(" {t:>3.0}°C"))
        .unwrap_or_else(|| "   N/A".to_string());

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "T ",
            Style::default().fg(theme.text_muted),
        )))
        .style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x, area.y, lbl_w, 1),
    );
    render_braille_line_chart(
        Rect::new(area.x + lbl_w, area.y, chart_w, 1),
        frame.buffer_mut(),
        theme.panel_bg,
        &temp_series,
        None,
        25.0,
        (temp_peak + 6.0).max(95.0),
        theme.gauge_track,
        theme.core_idle_low.to_color(),
        |t| theme.temp_color(t),
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            t_str,
            Style::default()
                .fg(theme.temp_color(cpu.temp_c.unwrap_or(45.0)))
                .add_modifier(Modifier::BOLD),
        )))
        .style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x + lbl_w + chart_w, area.y, val_w, 1),
    );

    // Row 1: CPU Power (RAPL) Braille micro-line chart, falling back to CPU Load % trend if RAPL unavailable.
    let has_power = cpu.power_watts.is_some() || history.peak(|s| s.power_watts).is_some();
    if has_power {
        let p_series = history.recent_series(max_pts, |s| s.power_watts);
        let p_peak = history
            .peak(|s| s.power_watts)
            .or(cpu.power_watts)
            .unwrap_or(80.0);
        let p_cap = if cpu.physical_cores >= 48 {
            350.0
        } else {
            200.0
        };
        let p_max = (p_peak * 1.15).max(p_cap).max(60.0);
        let p_str = cpu
            .power_watts
            .map(|pw| format!(" {pw:>4.0}W"))
            .unwrap_or_else(|| "    —".to_string());

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "W ",
                Style::default().fg(theme.text_muted),
            )))
            .style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, area.y + 1, lbl_w, 1),
        );
        render_braille_line_chart(
            Rect::new(area.x + lbl_w, area.y + 1, chart_w, 1),
            frame.buffer_mut(),
            theme.panel_bg,
            &p_series,
            None,
            0.0,
            p_max,
            theme.gauge_track,
            theme.bus_idle.to_color(),
            |pw| theme.power_color(pw, Some(p_cap)),
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                p_str,
                Style::default()
                    .fg(cpu
                        .power_watts
                        .map(|pw| theme.power_color(pw, Some(p_cap)))
                        .unwrap_or(theme.text_muted))
                    .add_modifier(Modifier::BOLD),
            )))
            .style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x + lbl_w + chart_w, area.y + 1, val_w, 1),
        );
    } else {
        let l_series = history.recent_series(max_pts, |s| Some(s.load_pct));
        let l_str = format!(" {:>3.0}% ", cpu.total_busy_percent);

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "L ",
                Style::default().fg(theme.text_muted),
            )))
            .style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, area.y + 1, lbl_w, 1),
        );
        render_braille_line_chart(
            Rect::new(area.x + lbl_w, area.y + 1, chart_w, 1),
            frame.buffer_mut(),
            theme.panel_bg,
            &l_series,
            None,
            0.0,
            100.0,
            theme.gauge_track,
            theme.bus_idle.to_color(),
            |v| theme.core_color(v.round() as u8, None, 0.0).to_color(),
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                l_str,
                Style::default()
                    .fg(theme
                        .core_color(cpu.total_busy_percent.round() as u8, None, 0.0)
                        .to_color())
                    .add_modifier(Modifier::BOLD),
            )))
            .style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x + lbl_w + chart_w, area.y + 1, val_w, 1),
        );
    }
}

#[inline]
fn pct_to_dots_8(pct: f32) -> usize {
    if pct < 3.0 {
        0
    } else {
        ((pct.clamp(0.0, 100.0) / 100.0) * 8.0).ceil() as usize
    }
    .min(8)
}

#[inline]
fn pct_to_dots_4(pct: f32) -> usize {
    if pct < 4.0 {
        0
    } else {
        ((pct.clamp(0.0, 100.0) / 100.0) * 4.0).ceil() as usize
    }
    .min(4)
}

#[inline]
fn load_color(pct: f32, theme: &Theme) -> Color {
    if pct < 3.0 {
        theme.gauge_track
    } else {
        theme.core_color(pct.round() as u8, None, 0.0).to_color()
    }
}

fn draw_vsep(buf: &mut Buffer, x: u16, y: u16, height: u16, theme: &Theme) {
    for dy in 0..height {
        let cell = &mut buf[(x, y + dy)];
        cell.set_char('│');
        cell.set_style(Style::default().fg(theme.border).bg(theme.panel_bg));
    }
}

fn draw_ccd_divider(buf: &mut Buffer, x: u16, y: u16, height: u16, theme: &Theme) {
    for dy in 0..height {
        let cell = &mut buf[(x, y + dy)];
        cell.set_char('┆');
        cell.set_style(Style::default().fg(theme.gauge_track).bg(theme.panel_bg));
    }
}

fn bar_filled<'a>(ratio: f64, width: usize, color: Color) -> Span<'a> {
    let filled = ((ratio.clamp(0.0, 1.0) * (width as f64)).round() as usize).min(width);
    Span::styled("━".repeat(filled), Style::default().fg(color))
}

fn bar_track<'a>(ratio: f64, width: usize, track_color: Color) -> Span<'a> {
    let filled = ((ratio.clamp(0.0, 1.0) * (width as f64)).round() as usize).min(width);
    let empty = width.saturating_sub(filled);
    Span::styled("─".repeat(empty), Style::default().fg(track_color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_matrix_mode_scales_cleanly_from_16c_to_256t_and_beyond() {
        // 16C/32T on a wide workstation -> spacious 2 cols/core
        assert_eq!(select_core_matrix_mode(16, 60), CoreMatrixMode::WidePairs);
        // 64C/128T Threadripper PRO on a 76-col center zone -> 1 col/core (8-level Braille!)
        assert_eq!(
            select_core_matrix_mode(64, 76),
            CoreMatrixMode::CompactPairs
        );
        // 128C/256T EPYC on a 76-col center zone -> stacked 2-row dense Braille (64 cols!)
        assert_eq!(
            select_core_matrix_mode(128, 76),
            CoreMatrixMode::StackedDense
        );
        // 128C/256T on a narrow 40-col zone -> peak-preserving buckets (never panics or blurs spikes)
        assert_eq!(
            select_core_matrix_mode(128, 40),
            CoreMatrixMode::PeakBuckets
        );
    }
}
