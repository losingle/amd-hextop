//! Shared formatting utilities, meter bars, inline Braille GPU trend rows,
//! and borderless process list rendering reused across Single-GPU and Multi-GPU views.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::collector::GpuSnapshot;
use crate::state::{AppState, GpuVisualState};
use crate::ui::sparkline::render_braille_line_chart;
use crate::ui::theme::Theme;

/// Semantic VRAM fill color (accent -> amber -> crimson).
pub fn vram_usage_color(vram_pct: f64, theme: &Theme) -> Color {
    if vram_pct >= 90.0 {
        theme.core_heavy_high.to_color()
    } else if vram_pct >= 65.0 {
        theme.core_heavy_low.to_color()
    } else {
        theme.accent
    }
}

/// Format a byte allocation cleanly into a fixed 5-character column (`24.2G`, `0.38G`, ` 57M`).
pub fn format_vram_compact(bytes: u64) -> String {
    let gib = (bytes as f64) / (1024.0 * 1024.0 * 1024.0);
    if gib >= 10.0 {
        format!("{gib:>4.1}G")
    } else if gib >= 0.1 {
        format!("{gib:>4.2}G")
    } else {
        let mib = (bytes as f64) / (1024.0 * 1024.0);
        format!("{mib:>4.0}M")
    }
}

/// Render a full horizontal meter bar line (`━━━━────`).
pub fn meter_bar_line<'a>(ratio: f64, width: usize, color: Color, theme: &Theme) -> Line<'a> {
    Line::from(vec![
        meter_bar_span(ratio, width, color),
        meter_track_span(ratio, width, theme.gauge_track),
    ])
}

/// Filled portion of a horizontal meter bar.
pub fn meter_bar_span<'a>(ratio: f64, width: usize, color: Color) -> Span<'a> {
    let filled = ((ratio.clamp(0.0, 1.0) * (width as f64)).round() as usize).min(width);
    Span::styled("━".repeat(filled), Style::default().fg(color))
}

/// Unfilled track portion of a horizontal meter bar.
pub fn meter_track_span<'a>(ratio: f64, width: usize, track_color: Color) -> Span<'a> {
    let filled = ((ratio.clamp(0.0, 1.0) * (width as f64)).round() as usize).min(width);
    let empty = width.saturating_sub(filled);
    Span::styled("─".repeat(empty), Style::default().fg(track_color))
}

/// Unicode-safe string truncation with trailing ellipsis `…`.
pub fn truncate_str(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else if max_chars == 1 {
        "…".to_string()
    } else {
        let mut out: String = s.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}

/// Shrink a rectangle horizontally by `cols` on both left and right edges
/// when wide enough, preventing text or sparklines from touching box borders.
#[inline]
pub fn pad_x(area: Rect, cols: u16) -> Rect {
    if area.width > cols * 2 + 4 {
        Rect::new(area.x + cols, area.y, area.width - cols * 2, area.height)
    } else {
        area
    }
}

/// Peak readout styled exactly like the `E35°` / `J36°` / `M36°` labels:
/// a single leading space, a muted `Max` label glued to the value, and no
/// ambiguous-width glyphs that some fonts render wider than one cell.
fn peak_spans<'a>(value: String, theme: &Theme) -> [Span<'a>; 3] {
    [
        Span::raw(" "),
        Span::styled("Max", Style::default().fg(theme.text_muted)),
        Span::styled(value, Style::default().fg(theme.text)),
    ]
}

/// Render a header row + 1-or-2-row Braille Temperature & Power trend pair inside `area`.
///
/// When `rich_headers` is `true` (multi-GPU tile sidebar), the headers carry the
/// full `TEMP E/J/M` and `PWR W/Cap` readouts directly above each curve so those
/// metrics are never duplicated in the same sidebar.
/// Returns the number of vertical rows consumed.
pub fn render_gpu_trend_blocks(
    frame: &mut Frame<'_>,
    area: Rect,
    gpu: &GpuSnapshot,
    visual: &GpuVisualState,
    theme: &Theme,
    chart_h: u16,
    rich_headers: bool,
) -> u16 {
    if area.width < 10 || area.height < 1 + chart_h {
        return 0;
    }

    let w = area.width;
    let max_pts = usize::from(w) * 2;
    let mut y = area.y;
    let y_end = area.y + area.height;

    // 1. Temperature trend (Junction primary + Edge secondary)
    let has_junc = gpu.junction_temp_c.is_some();
    let t_prim = if has_junc {
        visual
            .history
            .recent_series(max_pts, |s| s.junction_temp_c.or(s.edge_temp_c))
    } else {
        visual.history.recent_series(max_pts, |s| s.edge_temp_c)
    };
    let t_sec = if has_junc {
        Some(visual.history.recent_series(max_pts, |s| s.edge_temp_c))
    } else {
        None
    };
    let t_peak = visual
        .history
        .peak(|s| s.junction_temp_c.or(s.edge_temp_c))
        .or(gpu.junction_temp_c)
        .or(gpu.edge_temp_c);
    let t_now = gpu.junction_temp_c.or(gpu.edge_temp_c);

    let mut t_hdr = vec![Span::styled("TEMP ", Style::default().fg(theme.text_muted))];
    if rich_headers {
        if let Some(e) = gpu.edge_temp_c {
            t_hdr.push(Span::styled("E", Style::default().fg(theme.text_muted)));
            t_hdr.push(Span::styled(
                format!("{e:.0}°"),
                Style::default()
                    .fg(theme.temp_color(e))
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if let Some(j) = gpu.junction_temp_c {
            t_hdr.push(Span::styled(" J", Style::default().fg(theme.text_muted)));
            t_hdr.push(Span::styled(
                format!("{j:.0}°"),
                Style::default()
                    .fg(theme.temp_color(j))
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if let Some(m) = gpu.mem_temp_c {
            if w >= 22 {
                t_hdr.push(Span::styled(" M", Style::default().fg(theme.text_muted)));
                t_hdr.push(Span::styled(
                    format!("{m:.0}°"),
                    Style::default()
                        .fg(theme.temp_color(m))
                        .add_modifier(Modifier::BOLD),
                ));
            }
        }
        if gpu.edge_temp_c.is_none() && gpu.junction_temp_c.is_none() {
            t_hdr.push(Span::styled("N/A", Style::default().fg(theme.text_muted)));
        }
        if let Some(pk) = t_peak {
            if w >= 26 {
                t_hdr.extend(peak_spans(format!("{pk:.0}°"), theme));
            }
        }
    } else {
        t_hdr.push(Span::styled(
            if has_junc { "Junc " } else { "Edge " },
            Style::default().fg(theme.text_muted),
        ));
        if let Some(t) = t_now {
            t_hdr.push(Span::styled(
                format!("{t:.0}°C"),
                Style::default()
                    .fg(theme.temp_color(t))
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            t_hdr.push(Span::styled("N/A", Style::default().fg(theme.text_muted)));
        }
        if let Some(pk) = t_peak {
            t_hdr.extend(peak_spans(format!("{pk:.0}°"), theme));
        }
    }

    frame.render_widget(
        Paragraph::new(Line::from(t_hdr)).style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x, y, w, 1),
    );
    y += 1;

    render_braille_line_chart(
        Rect::new(area.x, y, w, chart_h),
        frame.buffer_mut(),
        theme.panel_bg,
        &t_prim,
        t_sec.as_deref(),
        25.0,
        t_peak.map(|p| (p + 6.0).max(95.0)).unwrap_or(95.0),
        theme.gauge_track,
        theme.core_idle_low.to_color(),
        |t| theme.temp_color(t),
    );
    y += chart_h;

    // Leave 1 breathing row between Temp curve and Power header when vertical budget allows.
    if y_end.saturating_sub(y) >= 2 + chart_h {
        y += 1;
    }

    // 2. Power draw trend
    if y + chart_h < y_end {
        let p_series = visual.history.recent_series(max_pts, |s| s.power_watts);
        let p_peak = visual.history.peak(|s| s.power_watts).or(gpu.power_watts);
        let cap_copy = gpu.power_cap_watts;
        let p_max = cap_copy
            .filter(|&c| c > 10.0)
            .map(|c| c * 1.18)
            .unwrap_or(100.0)
            .max(p_peak.unwrap_or(50.0) * 1.12)
            .max(50.0);

        let mut p_hdr = vec![Span::styled("PWR  ", Style::default().fg(theme.text_muted))];
        match (gpu.power_watts, cap_copy) {
            (Some(pw), Some(cap)) if rich_headers && cap > 0.0 && w >= 24 => {
                p_hdr.push(Span::styled(
                    format!("{pw:.0}W"),
                    Style::default()
                        .fg(theme.power_color(pw, cap_copy))
                        .add_modifier(Modifier::BOLD),
                ));
                p_hdr.push(Span::styled(
                    format!("/{cap:.0}W"),
                    Style::default().fg(theme.text_muted),
                ));
            }
            (Some(pw), _) => {
                p_hdr.push(Span::styled(
                    format!("{pw:.0}W"),
                    Style::default()
                        .fg(theme.power_color(pw, cap_copy))
                        .add_modifier(Modifier::BOLD),
                ));
            }
            (None, _) => {
                p_hdr.push(Span::styled("N/A", Style::default().fg(theme.text_muted)));
            }
        }
        if let Some(pk) = p_peak {
            p_hdr.extend(peak_spans(format!("{pk:.0}W"), theme));
        }

        frame.render_widget(
            Paragraph::new(Line::from(p_hdr)).style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, y, w, 1),
        );
        y += 1;

        render_braille_line_chart(
            Rect::new(area.x, y, w, chart_h),
            frame.buffer_mut(),
            theme.panel_bg,
            &p_series,
            None,
            0.0,
            p_max,
            theme.gauge_track,
            theme.bus_idle.to_color(),
            |pw| theme.power_color(pw, cap_copy),
        );
        y += chart_h;
    }

    y.saturating_sub(area.y)
}

/// Render ultra-compact 2-row inline `TEMP` + `PWR` Braille micro-line rows (`<lbl> <chart> <val>`).
/// Returns the number of rows consumed (0, 1, or 2).
pub fn render_gpu_inline_trends(
    frame: &mut Frame<'_>,
    area: Rect,
    gpu: &GpuSnapshot,
    visual: &GpuVisualState,
    theme: &Theme,
    wide_labels: bool,
) -> u16 {
    if area.height == 0 {
        return 0;
    }

    let lbl_w: u16 = if wide_labels { 5 } else { 2 };
    let val_w: u16 = if wide_labels { 6 } else { 5 };
    let chart_w = area.width.saturating_sub(lbl_w + val_w);
    if chart_w < 4 {
        return 0;
    }

    let max_pts = usize::from(chart_w) * 2;
    let mut rows_used = 0;

    // Row 0: Temperature
    let t_series = visual
        .history
        .recent_series(max_pts, |s| s.junction_temp_c.or(s.edge_temp_c));
    let t_peak = visual
        .history
        .peak(|s| s.junction_temp_c.or(s.edge_temp_c))
        .unwrap_or(70.0);
    let t_now = gpu.junction_temp_c.or(gpu.edge_temp_c);
    let t_str = match t_now {
        Some(t) if wide_labels => format!(" {t:>3.0}°C"),
        Some(t) => format!(" {t:>3.0}°"),
        None if wide_labels => "   N/A".to_string(),
        None => "    —".to_string(),
    };

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            if wide_labels { "TEMP " } else { "T " },
            Style::default().fg(theme.text_muted),
        )))
        .style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x, area.y, lbl_w, 1),
    );
    render_braille_line_chart(
        Rect::new(area.x + lbl_w, area.y, chart_w, 1),
        frame.buffer_mut(),
        theme.panel_bg,
        &t_series,
        None,
        25.0,
        (t_peak + 6.0).max(95.0),
        theme.gauge_track,
        theme.core_idle_low.to_color(),
        |t| theme.temp_color(t),
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            t_str,
            Style::default()
                .fg(theme.temp_color(t_now.unwrap_or(45.0)))
                .add_modifier(Modifier::BOLD),
        )))
        .style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x + lbl_w + chart_w, area.y, val_w, 1),
    );
    rows_used += 1;

    // Row 1: Power
    if area.height >= 2 {
        let p_series = visual.history.recent_series(max_pts, |s| s.power_watts);
        let p_peak = visual.history.peak(|s| s.power_watts).unwrap_or(50.0);
        let cap_copy = gpu.power_cap_watts;
        let p_max = cap_copy
            .filter(|&c| c > 10.0)
            .map(|c| c * 1.18)
            .unwrap_or(100.0)
            .max(p_peak * 1.12)
            .max(50.0);
        let p_str = match gpu.power_watts {
            Some(w) if wide_labels => format!(" {w:>4.0}W"),
            Some(w) => format!(" {w:>3.0}W"),
            None if wide_labels => "   N/A".to_string(),
            None => "    —".to_string(),
        };

        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                if wide_labels { "PWR  " } else { "W " },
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
            |pw| theme.power_color(pw, cap_copy),
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                p_str,
                Style::default()
                    .fg(gpu
                        .power_watts
                        .map(|pw| theme.power_color(pw, cap_copy))
                        .unwrap_or(theme.text_muted))
                    .add_modifier(Modifier::BOLD),
            )))
            .style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x + lbl_w + chart_w, area.y + 1, val_w, 1),
        );
        rows_used += 1;
    }

    rows_used
}

/// Borderless scrollable VRAM process table shared by Single-GPU and 3-GPU Cluster views.
pub fn render_process_table_inner(
    frame: &mut Frame<'_>,
    inner: Rect,
    gpu: &GpuSnapshot,
    visual: &GpuVisualState,
    app: &AppState,
    theme: &Theme,
) {
    if inner.width < 12 || inner.height == 0 {
        return;
    }

    if gpu.processes.is_empty() {
        let empty = Paragraph::new(Line::from(Span::styled(
            "No active VRAM allocations",
            Style::default().fg(theme.text_muted),
        )))
        .style(Style::default().bg(theme.panel_bg));
        frame.render_widget(empty, inner);
        return;
    }

    let total_procs = gpu.processes.len();
    let visible_rows = usize::from(inner.height.saturating_sub(1)).max(1);
    let max_scroll = total_procs.saturating_sub(visible_rows);
    let scroll = app.process_scroll.min(max_scroll);

    let mut lines = Vec::with_capacity(usize::from(inner.height));
    let w = usize::from(inner.width);
    let pid_w: usize = if w < 30 { 5 } else { 6 };
    // Layout: "● "(2) + pid(pid_w) + " "(1) + name(name_w) + " "(1) + size(5) + " "(1) + hex(4)
    let fixed_cols: usize = 2 + pid_w + 1 + 1 + 5 + 1 + 4;
    let name_width = w.saturating_sub(fixed_cols).clamp(4, 26);

    if inner.height >= 2 {
        let header = format!(
            "● {:<pid_w$} {:<name_width$} {:>5} {:>4}",
            "PID", "NAME", "VRAM", "HEX"
        );
        lines.push(Line::from(Span::styled(
            header,
            Style::default()
                .fg(theme.text_muted)
                .add_modifier(Modifier::DIM),
        )));
    }

    for (idx, proc) in gpu
        .processes
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible_rows)
    {
        let dot_color = theme.process_color(proc.pid, proc.is_system).to_color();
        let hex_count = visual.process_hex_counts.get(idx).copied().unwrap_or(0);
        let pid_raw = if proc.is_system {
            "SYS".to_string()
        } else {
            proc.pid.to_string()
        };
        let pid_str = format!("{:<pid_w$}", truncate_str(&pid_raw, pid_w));
        let size_str = format_vram_compact(proc.vram_bytes);
        let trunc_name = truncate_str(&proc.name, name_width);

        lines.push(Line::from(vec![
            Span::styled("● ", Style::default().fg(dot_color)),
            Span::styled(pid_str, Style::default().fg(theme.text_muted)),
            Span::raw(" "),
            Span::styled(
                format!("{trunc_name:<name_width$}"),
                Style::default().fg(theme.text),
            ),
            Span::raw(" "),
            Span::styled(
                size_str,
                Style::default()
                    .fg(theme.title)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {hex_count:>3}⬡"), Style::default().fg(dot_color)),
        ]));
    }

    let para = Paragraph::new(lines).style(Style::default().bg(theme.panel_bg));
    frame.render_widget(para, inner);
}
