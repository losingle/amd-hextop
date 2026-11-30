//! Multi-GPU cockpit tile telemetry views:
//! - Horizontal tile sidebar (`render_tile_sidebar`)
//! - Vertical compact bottom strip (`render_compact_strip`)
//! - 3-GPU 4th-quadrant Cluster Summary & Active Inspector (`render_cluster_inspector`)

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;

use crate::collector::{GpuSnapshot, SystemSnapshot};
use crate::state::{fan_rotor_glyph, AppState, GpuVisualState};
use crate::ui::format::{
    format_vram_compact, meter_bar_line, meter_bar_span, meter_track_span,
    render_gpu_inline_trends, render_gpu_trend_blocks, render_process_table_inner, truncate_str,
    vram_usage_color,
};
use crate::ui::theme::Theme;

/// Render borderless GPU Telemetry + Braille Temp/Power Micro-Line Charts + Top Processes
/// inside the right sub-pane of a unified multi-GPU cockpit tile.
pub fn render_tile_sidebar(
    frame: &mut Frame<'_>,
    area: Rect,
    gpu: &GpuSnapshot,
    visual: &GpuVisualState,
    theme: &Theme,
) {
    if area.width < 12 || area.height < 4 {
        return;
    }

    let mut y = area.y;
    let y_end = area.y + area.height;
    let w = area.width;
    let compact = w < 26;

    // 1. VRAM summary + optional bar
    let vram_pct = gpu.vram_percent();
    let vram_color = vram_usage_color(vram_pct, theme);
    let vram_line = Line::from(vec![
        Span::styled(
            if compact { "VR " } else { "VRAM " },
            Style::default().fg(theme.text_muted),
        ),
        Span::styled(
            format!("{:.1}/{:.0}G", gpu.vram_used_gib(), gpu.vram_total_gib()),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" ({:.0}%)", vram_pct),
            Style::default().fg(vram_color).add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(vram_line).style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x, y, w, 1),
    );
    y += 1;

    if y < y_end && area.height >= 13 {
        let bw = usize::from(w.saturating_sub(1)).clamp(4, 34);
        frame.render_widget(
            Paragraph::new(meter_bar_line(vram_pct / 100.0, bw, vram_color, theme))
                .style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, y, w, 1),
        );
        y += 1;
    }
    if y >= y_end {
        return;
    }

    // 2. GFX & UMC
    let gfx_pct = gpu.gpu_busy_percent;
    let umc_pct = gpu.mem_busy_percent;
    let gfx_color = theme
        .core_color(gfx_pct.unwrap_or(0), gpu.junction_temp_c, 0.0)
        .to_color();
    let umc_color = if umc_pct.unwrap_or(0) >= 75 {
        theme.bus_head.to_color()
    } else {
        theme.bus_tail.to_color()
    };

    if area.height >= 10 {
        let bw = usize::from(w.saturating_sub(11)).clamp(4, 24);
        for (lbl, pct, col) in [("GFX  ", gfx_pct, gfx_color), ("UMC  ", umc_pct, umc_color)] {
            if y >= y_end {
                return;
            }
            let val_str = pct
                .map(|v| format!("{v:>3}%"))
                .unwrap_or_else(|| " N/A".to_string());
            let ratio = f64::from(pct.unwrap_or(0)) / 100.0;
            let line = Line::from(vec![
                Span::styled(lbl, Style::default().fg(theme.text_muted)),
                Span::styled(
                    val_str,
                    Style::default().fg(col).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                meter_bar_span(ratio, bw, col),
                meter_track_span(ratio, bw, theme.gauge_track),
            ]);
            frame.render_widget(
                Paragraph::new(line).style(Style::default().bg(theme.panel_bg)),
                Rect::new(area.x, y, w, 1),
            );
            y += 1;
        }
    } else {
        let g = gfx_pct
            .map(|v| format!("{v}%"))
            .unwrap_or_else(|| "—".to_string());
        let u = umc_pct
            .map(|v| format!("{v}%"))
            .unwrap_or_else(|| "—".to_string());
        let combined = Line::from(vec![
            Span::styled("G ", Style::default().fg(theme.text_muted)),
            Span::styled(
                g,
                Style::default().fg(gfx_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled("  U ", Style::default().fg(theme.text_muted)),
            Span::styled(
                u,
                Style::default().fg(umc_color).add_modifier(Modifier::BOLD),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(combined).style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, y, w, 1),
        );
        y += 1;
    }
    if y >= y_end {
        return;
    }

    // 3. Power & Fan
    let rotor = fan_rotor_glyph(visual.fan_phase, gpu.fan_rpm, gpu.fan_percent);
    let fan_color = theme.fan_color(gpu.fan_percent, gpu.fan_rpm);
    if area.height >= 12 {
        let pwr_line = match (gpu.power_watts, gpu.power_cap_watts) {
            (Some(pw), Some(cap)) if cap > 0.0 && !compact => Line::from(vec![
                Span::styled("PWR  ", Style::default().fg(theme.text_muted)),
                Span::styled(
                    format!("{pw:.0} W"),
                    Style::default()
                        .fg(theme.power_color(pw, gpu.power_cap_watts))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" / {cap:.0} W"),
                    Style::default().fg(theme.text_muted),
                ),
            ]),
            (Some(pw), _) => Line::from(vec![
                Span::styled("PWR  ", Style::default().fg(theme.text_muted)),
                Span::styled(
                    format!("{pw:.0} W"),
                    Style::default()
                        .fg(theme.power_color(pw, gpu.power_cap_watts))
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            (None, _) => Line::from(vec![
                Span::styled("PWR  ", Style::default().fg(theme.text_muted)),
                Span::styled("N/A", Style::default().fg(theme.text_muted)),
            ]),
        };
        frame.render_widget(
            Paragraph::new(pwr_line).style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, y, w, 1),
        );
        y += 1;

        if y < y_end {
            let fan_txt = match (gpu.fan_rpm, gpu.fan_percent) {
                (Some(rpm), Some(pct)) => format!("{rpm} RPM ({pct}%)"),
                (Some(rpm), None) => format!("{rpm} RPM"),
                (None, Some(pct)) => format!("{pct}%"),
                (None, None) => "Passive".to_string(),
            };
            let fan_line = Line::from(vec![
                Span::styled("FAN  ", Style::default().fg(theme.text_muted)),
                Span::styled(
                    format!("{rotor} "),
                    Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(fan_txt, Style::default().fg(fan_color)),
            ]);
            frame.render_widget(
                Paragraph::new(fan_line).style(Style::default().bg(theme.panel_bg)),
                Rect::new(area.x, y, w, 1),
            );
            y += 1;
        }
    } else {
        let pw_str = gpu
            .power_watts
            .map(|pw| format!("{pw:.0}W"))
            .unwrap_or_else(|| "—".to_string());
        let fn_str = match (gpu.fan_rpm, gpu.fan_percent) {
            (Some(rpm), Some(pct)) => format!("{rpm}r {pct}%"),
            (Some(rpm), None) => format!("{rpm}r"),
            (None, Some(pct)) => format!("{pct}%"),
            (None, None) => "Pass".to_string(),
        };
        let pf = Line::from(vec![
            Span::styled(
                pw_str,
                Style::default()
                    .fg(gpu
                        .power_watts
                        .map(|pw| theme.power_color(pw, gpu.power_cap_watts))
                        .unwrap_or(theme.text))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                format!("{rotor} "),
                Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(fn_str, Style::default().fg(fan_color)),
        ]);
        frame.render_widget(
            Paragraph::new(pf).style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, y, w, 1),
        );
        y += 1;
    }
    if y >= y_end {
        return;
    }

    // 4. Temps (Edge / Junc / Mem)
    let mut tspans = vec![Span::styled(
        if compact { "T " } else { "TEMP " },
        Style::default().fg(theme.text_muted),
    )];
    if let Some(e) = gpu.edge_temp_c {
        tspans.push(Span::styled("E", Style::default().fg(theme.text_muted)));
        tspans.push(Span::styled(
            format!("{e:.0}°"),
            Style::default()
                .fg(theme.temp_color(e))
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(j) = gpu.junction_temp_c {
        tspans.push(Span::styled(" J", Style::default().fg(theme.text_muted)));
        tspans.push(Span::styled(
            format!("{j:.0}°"),
            Style::default()
                .fg(theme.temp_color(j))
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(m) = gpu.mem_temp_c {
        if w >= 22 {
            tspans.push(Span::styled(" M", Style::default().fg(theme.text_muted)));
            tspans.push(Span::styled(
                format!("{m:.0}°"),
                Style::default()
                    .fg(theme.temp_color(m))
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }
    frame.render_widget(
        Paragraph::new(Line::from(tspans)).style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x, y, w, 1),
    );
    y += 1;

    // 5. Clocks
    if y < y_end && area.height >= 14 {
        let sclk = gpu
            .sclk_mhz
            .map(|m| format!("{m}"))
            .unwrap_or_else(|| "—".to_string());
        let mclk = gpu
            .mclk_mhz
            .map(|m| format!("{m}"))
            .unwrap_or_else(|| "—".to_string());
        let clk_line = Line::from(vec![
            Span::styled("CLK  ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{sclk}/{mclk} MHz"),
                Style::default().fg(theme.text),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(clk_line).style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, y, w, 1),
        );
        y += 1;
    }

    // 6. Braille Temp & Power Micro-Line Charts
    let rem = y_end.saturating_sub(y);
    if rem >= 2 {
        let trend_rect = Rect::new(area.x, y, w, rem);
        let used = if rem >= 9 {
            render_gpu_trend_blocks(frame, trend_rect, gpu, visual, theme, 2, false)
        } else if rem >= 6 {
            render_gpu_trend_blocks(frame, trend_rect, gpu, visual, theme, 1, false)
        } else {
            render_gpu_inline_trends(frame, trend_rect, gpu, visual, theme, false)
        };
        y += used;
    }

    // 7. Top VRAM processes filling remaining vertical rows
    if y < y_end {
        let proc_rows = usize::from(y_end - y);
        let name_w = usize::from(w).saturating_sub(9).clamp(4, 18);
        if gpu.processes.is_empty() {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "Idle VRAM",
                    Style::default().fg(theme.text_muted),
                )))
                .style(Style::default().bg(theme.panel_bg)),
                Rect::new(area.x, y, w, 1),
            );
        } else {
            for (i, proc) in gpu.processes.iter().take(proc_rows).enumerate() {
                let dot = theme.process_color(proc.pid, proc.is_system).to_color();
                let sz = format_vram_compact(proc.vram_bytes);
                let line = Line::from(vec![
                    Span::styled("● ", Style::default().fg(dot)),
                    Span::styled(
                        format!("{:<name_w$}", truncate_str(&proc.name, name_w)),
                        Style::default().fg(theme.text),
                    ),
                    Span::raw(" "),
                    Span::styled(
                        sz,
                        Style::default()
                            .fg(theme.title)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]);
                frame.render_widget(
                    Paragraph::new(line).style(Style::default().bg(theme.panel_bg)),
                    Rect::new(area.x, y + (i as u16), w, 1),
                );
            }
        }
    }
}

/// Render a compact bottom telemetry strip per GPU (vertical Top-Honeycomb / Bottom-Strip layout).
pub fn render_compact_strip(
    frame: &mut Frame<'_>,
    area: Rect,
    gpu: &GpuSnapshot,
    visual: &GpuVisualState,
    theme: &Theme,
) {
    if area.width < 12 || area.height == 0 {
        return;
    }

    let gfx_str = gpu
        .gpu_busy_percent
        .map(|v| format!("{v}%"))
        .unwrap_or_else(|| "N/A".to_string());
    let umc_str = gpu
        .mem_busy_percent
        .map(|v| format!("{v}%"))
        .unwrap_or_else(|| "N/A".to_string());
    let pwr_str = gpu
        .power_watts
        .map(|w| format!("{w:.0}W"))
        .unwrap_or_else(|| "—".to_string());
    let temp_str = match (gpu.edge_temp_c, gpu.junction_temp_c, gpu.mem_temp_c) {
        (Some(e), Some(j), Some(m)) if area.width >= 42 => format!("{e:.0}°/{j:.0}°/{m:.0}°C"),
        (Some(e), Some(j), _) => format!("{e:.0}°/{j:.0}°C"),
        (Some(e), None, _) => format!("{e:.0}°C"),
        _ => "—".to_string(),
    };

    let rotor = fan_rotor_glyph(visual.fan_phase, gpu.fan_rpm, gpu.fan_percent);
    let fan_color = theme.fan_color(gpu.fan_percent, gpu.fan_rpm);
    let fan_str = match (gpu.fan_rpm, gpu.fan_percent) {
        (Some(rpm), Some(pct)) => format!("{rpm}r({pct}%)"),
        (Some(rpm), None) => format!("{rpm}r"),
        (None, Some(pct)) => format!("{pct}%"),
        (None, None) => "Passive".to_string(),
    };

    // Row 0: VRAM + GFX + UMC
    let row0 = Line::from(vec![
        Span::styled("VRAM ", Style::default().fg(theme.text_muted)),
        Span::styled(
            format!(
                "{:.1}/{:.1}G ({:.0}%)",
                gpu.vram_used_gib(),
                gpu.vram_total_gib(),
                gpu.vram_percent()
            ),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  GFX ", Style::default().fg(theme.text_muted)),
        Span::styled(
            gfx_str,
            Style::default()
                .fg(theme
                    .core_color(gpu.gpu_busy_percent.unwrap_or(0), gpu.junction_temp_c, 0.0)
                    .to_color())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  UMC ", Style::default().fg(theme.text_muted)),
        Span::styled(
            umc_str,
            Style::default()
                .fg(theme.bus_head.to_color())
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(row0).style(Style::default().bg(theme.panel_bg)),
        Rect::new(area.x, area.y, area.width, 1),
    );

    // Row 1: Power + Animated Fan + Temps
    if area.height >= 2 {
        let row1 = Line::from(vec![
            Span::styled("PWR ", Style::default().fg(theme.text_muted)),
            Span::styled(
                pwr_str,
                Style::default()
                    .fg(gpu
                        .power_watts
                        .map(|w| theme.power_color(w, gpu.power_cap_watts))
                        .unwrap_or(theme.text))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                format!("{rotor} "),
                Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(fan_str, Style::default().fg(fan_color)),
            Span::styled("  T ", Style::default().fg(theme.text_muted)),
            Span::styled(
                temp_str,
                Style::default()
                    .fg(theme.temp_color(gpu.junction_temp_c.or(gpu.edge_temp_c).unwrap_or(45.0))),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(row1).style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );
    }

    // Rows 2..4: Inline Braille Temp & Power micro-line charts
    if area.height >= 4 {
        render_gpu_inline_trends(
            frame,
            Rect::new(area.x, area.y + 2, area.width, 2),
            gpu,
            visual,
            theme,
            true,
        );
    }

    // Bottom row: Top processes colored badges
    let proc_row = if area.height >= 5 {
        Some(area.y + 4)
    } else if area.height == 3 {
        Some(area.y + 2)
    } else {
        None
    };

    if let Some(py) = proc_row {
        let mut proc_spans = Vec::new();
        for proc in gpu.processes.iter().take(3) {
            let dot = theme.process_color(proc.pid, proc.is_system).to_color();
            let gib = (proc.vram_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            proc_spans.push(Span::styled("● ", Style::default().fg(dot)));
            proc_spans.push(Span::styled(
                format!("{} {:.1}G  ", truncate_str(&proc.name, 12), gib),
                Style::default().fg(theme.text),
            ));
        }
        if proc_spans.is_empty() {
            proc_spans.push(Span::styled(
                "Idle VRAM",
                Style::default().fg(theme.text_muted),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(proc_spans)).style(Style::default().bg(theme.panel_bg)),
            Rect::new(area.x, py, area.width, 1),
        );
    }
}

/// Render the 4th-quadrant Cluster Summary & Active GPU Inspector when
/// exactly 3 GPUs occupy a 2×2 grid on one screen.
pub fn render_cluster_inspector(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &SystemSnapshot,
    app: &AppState,
    theme: &Theme,
) {
    let active_idx = app.active_gpu.min(snapshot.gpus.len().saturating_sub(1));
    let active_gpu = &snapshot.gpus[active_idx];
    let title = format!(
        " Cluster ({} GPUs) · Focus: {} ",
        snapshot.gpus.len(),
        active_gpu.card_name
    );

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.border).bg(theme.panel_bg))
        .style(Style::default().bg(theme.panel_bg))
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 16 || inner.height < 4 {
        return;
    }

    let total_vram_used: u64 = snapshot.gpus.iter().map(|g| g.vram_used_bytes).sum();
    let total_vram_cap: u64 = snapshot.gpus.iter().map(|g| g.vram_total_bytes).sum();
    let total_pwr: f32 = snapshot.gpus.iter().filter_map(|g| g.power_watts).sum();
    let total_cus: u32 = snapshot.gpus.iter().map(|g| g.cu_count).sum();
    let peak_temp: Option<f32> = snapshot
        .gpus
        .iter()
        .filter_map(|g| g.junction_temp_c.or(g.edge_temp_c))
        .reduce(f32::max);

    let used_gib = (total_vram_used as f64) / (1024.0 * 1024.0 * 1024.0);
    let cap_gib = (total_vram_cap as f64) / (1024.0 * 1024.0 * 1024.0);
    let vram_pct = if total_vram_cap > 0 {
        (total_vram_used as f64 / total_vram_cap as f64) * 100.0
    } else {
        0.0
    };

    let mut y = inner.y;
    let y_end = inner.y + inner.height;

    let agg_line = Line::from(vec![
        Span::styled("TOTAL ", Style::default().fg(theme.text_muted)),
        Span::styled(
            format!("{used_gib:.1}/{cap_gib:.1}G ({vram_pct:.0}%)"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  PWR ", Style::default().fg(theme.text_muted)),
        Span::styled(
            format!("{total_pwr:.0}W"),
            Style::default()
                .fg(theme.power_color(total_pwr, Some(660.0)))
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(agg_line).style(Style::default().bg(theme.panel_bg)),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    if y < y_end {
        let meta_line = Line::from(vec![
            Span::styled("COMPUTE ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{total_cus} CUs"),
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled("  PEAK ", Style::default().fg(theme.text_muted)),
            Span::styled(
                peak_temp
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| "—".to_string()),
                Style::default()
                    .fg(theme.temp_color(peak_temp.unwrap_or(40.0)))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  HEX {}", app.granularity.label()),
                Style::default().fg(theme.text_muted),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(meta_line).style(Style::default().bg(theme.panel_bg)),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }

    if y < y_end {
        let sep = "─".repeat(usize::from(inner.width));
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                sep,
                Style::default().fg(theme.border),
            )))
            .style(Style::default().bg(theme.panel_bg)),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }

    if y < y_end {
        if let Some(visual) = app.gpu_visuals.get(&active_gpu.pci_slot) {
            let rem_rect = Rect::new(inner.x, y, inner.width, y_end - y);
            render_process_table_inner(frame, rem_rect, active_gpu, visual, app, theme);
        }
    }
}
