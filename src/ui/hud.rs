//! Single-GPU Telemetry HUD, Thermal & Power Trend Panel, Process Legend,
//! bottom hotkey status bar, and No-GPU fallback card.

use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Wrap};
use ratatui::Frame;

use crate::collector::{GpuSnapshot, SystemSnapshot};
use crate::state::{fan_rotor_glyph, AppState, GpuVisualState};
use crate::ui::format::{
    meter_bar_line, meter_bar_span, meter_track_span, pad_x, render_gpu_trend_blocks,
    render_process_table_inner, vram_usage_color,
};
use crate::ui::theme::Theme;

/// Render the top-right Telemetry HUD panel in Single-GPU / Zoomed view.
pub fn render_telemetry_hud(
    frame: &mut Frame<'_>,
    area: Rect,
    gpu: &GpuSnapshot,
    visual: &GpuVisualState,
    app: &AppState,
    theme: &Theme,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.border).bg(theme.panel_bg))
        .style(Style::default().bg(theme.panel_bg))
        .title(Span::styled(
            " Telemetry HUD ",
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ));

    let inner = pad_x(block.inner(area), 1);
    frame.render_widget(block, area);

    if inner.width < 10 || inner.height < 3 {
        return;
    }

    let bar_width = usize::from(inner.width.saturating_sub(18)).clamp(5, 22);
    let vram_pct = gpu.vram_percent();
    let vram_color = vram_usage_color(vram_pct, theme);
    let gfx_pct = gpu.gpu_busy_percent;
    let umc_pct = gpu.mem_busy_percent;

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(11);

    // VRAM bar + GiB readout
    lines.push(Line::from(vec![
        Span::styled("VRAM ", Style::default().fg(theme.text_muted)),
        Span::styled(
            format!("{:.1}/{:.1}G ", gpu.vram_used_gib(), gpu.vram_total_gib()),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("({:.0}%)", vram_pct),
            Style::default().fg(vram_color).add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(meter_bar_line(
        vram_pct / 100.0,
        bar_width + 10,
        vram_color,
        theme,
    ));

    // GFX Busy
    let gfx_color = theme
        .core_color(gfx_pct.unwrap_or(0), gpu.junction_temp_c, 0.0)
        .to_color();
    lines.push(Line::from(vec![
        Span::styled("GFX  ", Style::default().fg(theme.text_muted)),
        Span::styled(
            gfx_pct
                .map(|v| format!("{v:>3}%"))
                .unwrap_or_else(|| " N/A".to_string()),
            Style::default().fg(gfx_color).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        meter_bar_span(
            f64::from(gfx_pct.unwrap_or(0)) / 100.0,
            bar_width,
            gfx_color,
        ),
        meter_track_span(
            f64::from(gfx_pct.unwrap_or(0)) / 100.0,
            bar_width,
            theme.gauge_track,
        ),
    ]));

    // UMC Memory Bus
    let umc_color = if umc_pct.unwrap_or(0) >= 75 {
        theme.bus_head.to_color()
    } else {
        theme.bus_tail.to_color()
    };
    lines.push(Line::from(vec![
        Span::styled("UMC  ", Style::default().fg(theme.text_muted)),
        Span::styled(
            umc_pct
                .map(|v| format!("{v:>3}%"))
                .unwrap_or_else(|| " N/A".to_string()),
            Style::default().fg(umc_color).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        meter_bar_span(
            f64::from(umc_pct.unwrap_or(0)) / 100.0,
            bar_width,
            umc_color,
        ),
        meter_track_span(
            f64::from(umc_pct.unwrap_or(0)) / 100.0,
            bar_width,
            theme.gauge_track,
        ),
    ]));

    // Power
    let power_line = match (gpu.power_watts, gpu.power_cap_watts) {
        (Some(w), Some(cap)) if cap > 0.0 => Line::from(vec![
            Span::styled("PWR  ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{w:.1} W"),
                Style::default()
                    .fg(theme.power_color(w, gpu.power_cap_watts))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" / {cap:.0} W"),
                Style::default().fg(theme.text_muted),
            ),
        ]),
        (Some(w), _) => Line::from(vec![
            Span::styled("PWR  ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{w:.1} W"),
                Style::default()
                    .fg(theme.power_color(w, None))
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        (None, _) => Line::from(vec![
            Span::styled("PWR  ", Style::default().fg(theme.text_muted)),
            Span::styled("N/A", Style::default().fg(theme.text_muted)),
        ]),
    };
    lines.push(power_line);

    // Fan speed (RPM + PWM % + animated turbine rotor + duty bar)
    let rotor = fan_rotor_glyph(visual.fan_phase, gpu.fan_rpm, gpu.fan_percent);
    let fan_color = theme.fan_color(gpu.fan_percent, gpu.fan_rpm);
    let fan_line = match (gpu.fan_rpm, gpu.fan_percent) {
        (Some(rpm), Some(pct)) if inner.width >= 32 => {
            let fbar = usize::from(inner.width.saturating_sub(25)).clamp(4, 12);
            Line::from(vec![
                Span::styled("FAN  ", Style::default().fg(theme.text_muted)),
                Span::styled(
                    format!("{rotor} "),
                    Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{pct:>3}% "),
                    Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
                ),
                meter_bar_span(f64::from(pct) / 100.0, fbar, fan_color),
                meter_track_span(f64::from(pct) / 100.0, fbar, theme.gauge_track),
                Span::styled(format!(" {rpm}r"), Style::default().fg(theme.text)),
            ])
        }
        (Some(rpm), Some(pct)) => Line::from(vec![
            Span::styled("FAN  ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{rotor} "),
                Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{rpm} RPM "),
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("({pct}%)"), Style::default().fg(fan_color)),
        ]),
        (Some(rpm), None) => Line::from(vec![
            Span::styled("FAN  ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{rotor} {rpm} RPM"),
                Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
            ),
        ]),
        (None, Some(pct)) => Line::from(vec![
            Span::styled("FAN  ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{rotor} {pct}%"),
                Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
            ),
        ]),
        (None, None) => Line::from(vec![
            Span::styled("FAN  ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{rotor} Passive"),
                Style::default().fg(theme.text_muted),
            ),
        ]),
    };
    lines.push(fan_line);

    // Thermals (Edge + optional Junction + optional Mem)
    let compact_temp = inner.width < 32;
    let mut temp_spans = vec![Span::styled("TEMP ", Style::default().fg(theme.text_muted))];
    match gpu.edge_temp_c {
        Some(e) => {
            temp_spans.push(Span::styled(
                if compact_temp { "E " } else { "Edge " },
                Style::default().fg(theme.text_muted),
            ));
            temp_spans.push(Span::styled(
                format!("{e:.0}°"),
                Style::default()
                    .fg(theme.temp_color(e))
                    .add_modifier(Modifier::BOLD),
            ));
        }
        None => {
            temp_spans.push(Span::styled("N/A", Style::default().fg(theme.text_muted)));
        }
    }
    if let Some(j) = gpu.junction_temp_c {
        temp_spans.push(Span::styled(
            if compact_temp { " J " } else { " Junc " },
            Style::default().fg(theme.text_muted),
        ));
        temp_spans.push(Span::styled(
            format!("{j:.0}°"),
            Style::default()
                .fg(theme.temp_color(j))
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(m) = gpu.mem_temp_c {
        temp_spans.push(Span::styled(
            if compact_temp { " M " } else { " Mem " },
            Style::default().fg(theme.text_muted),
        ));
        temp_spans.push(Span::styled(
            format!("{m:.0}°"),
            Style::default()
                .fg(theme.temp_color(m))
                .add_modifier(Modifier::BOLD),
        ));
    }
    if gpu.edge_temp_c.is_some() {
        temp_spans.push(Span::styled("C", Style::default().fg(theme.text_muted)));
    }
    lines.push(Line::from(temp_spans));

    // Clocks (SCLK / MCLK)
    let sclk_str = gpu
        .sclk_mhz
        .map(|m| format!("{m}"))
        .unwrap_or_else(|| "—".to_string());
    let mclk_str = gpu
        .mclk_mhz
        .map(|m| format!("{m}"))
        .unwrap_or_else(|| "—".to_string());
    lines.push(Line::from(vec![
        Span::styled("CLK  ", Style::default().fg(theme.text_muted)),
        Span::styled("S ", Style::default().fg(theme.text_muted)),
        Span::styled(
            sclk_str,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · M ", Style::default().fg(theme.text_muted)),
        Span::styled(
            mclk_str,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" MHz", Style::default().fg(theme.text_muted)),
    ]));

    // Honeycomb Matrix density & concentric ring layout
    if inner.height >= 9 {
        let eff_mib = visual.effective_mib_per_cell(gpu.vram_total_bytes);
        lines.push(Line::from(vec![
            Span::styled("HEX  ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!("{eff_mib:.0} MiB"),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("/⬡ ({} closed)", visual.layout.vram_cell_count),
                Style::default().fg(theme.text_muted),
            ),
        ]));
    }
    if inner.height >= 10 {
        lines.push(Line::from(vec![
            Span::styled("RING ", Style::default().fg(theme.text_muted)),
            Span::styled(
                format!(
                    "0..{} CU · {} UMC · {}..{} VRAM",
                    visual.layout.r_cu,
                    visual.layout.bus_ring,
                    visual.layout.vram_start_ring,
                    visual.layout.vram_end_ring
                ),
                Style::default().fg(theme.text),
            ),
        ]));
    }
    if inner.height >= 11 {
        lines.push(Line::from(vec![
            Span::styled("PCI  ", Style::default().fg(theme.text_muted)),
            Span::styled(gpu.pci_slot.clone(), Style::default().fg(theme.text)),
            Span::styled(
                format!(" · {}", app.theme.name()),
                Style::default().fg(theme.text_muted),
            ),
        ]));
    }

    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.panel_bg)),
        inner,
    );
}

/// Render the Thermal & Power History Braille micro-line chart panel in Single-GPU view.
pub fn render_trend_panel(
    frame: &mut Frame<'_>,
    area: Rect,
    gpu: &GpuSnapshot,
    visual: &GpuVisualState,
    theme: &Theme,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.border).bg(theme.panel_bg))
        .style(Style::default().bg(theme.panel_bg))
        .title(Span::styled(
            " Thermal & Power Trend ",
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ));

    let inner = pad_x(block.inner(area), 1);
    frame.render_widget(block, area);

    if inner.width < 12 || inner.height < 4 {
        return;
    }

    let chart_h: u16 = if inner.height >= 6 { 2 } else { 1 };
    render_gpu_trend_blocks(frame, inner, gpu, visual, theme, chart_h, false);
}

/// Render the bottom-right scrollable Process Legend panel in Single-GPU view.
pub fn render_process_legend(
    frame: &mut Frame<'_>,
    area: Rect,
    gpu: &GpuSnapshot,
    visual: &GpuVisualState,
    app: &AppState,
    theme: &Theme,
) {
    let total_procs = gpu.processes.len();
    let title = if total_procs > 0 {
        format!(" VRAM Processes ({total_procs}) ")
    } else {
        " VRAM Processes ".to_string()
    };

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

    let inner = pad_x(block.inner(area), 1);
    frame.render_widget(block, area);
    render_process_table_inner(frame, inner, gpu, visual, app, theme);
}

/// Render the 1-line bottom hotkey & cluster summary status bar.
pub fn render_status_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &SystemSnapshot,
    app: &AppState,
    theme: &Theme,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let gpu_count = snapshot.gpus.len();
    let gpu_indicator = if gpu_count > 1 {
        format!("GPU {}/{}", app.active_gpu + 1, gpu_count)
    } else if gpu_count == 1 {
        "GPU 1/1".to_string()
    } else {
        "No GPU".to_string()
    };

    let key = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let lbl = Style::default().fg(theme.text_muted);
    let compact = area.width < 98;

    let mut spans = vec![
        Span::styled(
            if compact { " hextop " } else { " amd-hextop " },
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("[q]", key),
        Span::styled(if compact { "Quit " } else { " Quit " }, lbl),
        Span::styled("[g]", key),
        Span::styled(
            if compact {
                format!("{}M ", app.granularity.mib())
            } else {
                format!(" {} ", app.granularity.label())
            },
            lbl,
        ),
        Span::styled("[v]", key),
        Span::styled(
            if compact {
                format!("{} ", app.render_mode.label())
            } else {
                format!(" {} ", app.render_mode.label())
            },
            lbl,
        ),
    ];

    if gpu_count > 1 {
        spans.push(Span::styled("[Tab]", key));
        spans.push(Span::styled(
            if compact {
                format!("{}/{} ", app.active_gpu + 1, gpu_count)
            } else {
                format!(" {gpu_indicator} ")
            },
            lbl,
        ));
        spans.push(Span::styled("[z]", key));
        spans.push(Span::styled(
            if compact {
                (if app.single_focus { "All " } else { "1x " }).to_string()
            } else if app.single_focus {
                format!(" All({}x) ", gpu_count.min(4))
            } else {
                " Zoom ".to_string()
            },
            lbl,
        ));
    }

    let short_theme = match app.theme {
        crate::state::ThemeId::CyberReactor => "Cyber",
        crate::state::ThemeId::IndustrialAmber => "Amber",
        crate::state::ThemeId::MatrixEmerald => "Matrix",
    };
    spans.push(Span::styled("[c]", key));
    spans.push(Span::styled(
        if compact {
            if app.show_cpu {
                "CPU "
            } else {
                "+CPU "
            }
        } else if app.show_cpu {
            " CPU "
        } else {
            " +CPU "
        },
        lbl,
    ));
    spans.push(Span::styled("[m]", key));
    spans.push(Span::styled(
        if compact {
            format!("{short_theme} ")
        } else {
            format!(" {} ", app.theme.name())
        },
        lbl,
    ));
    spans.push(Span::styled("[p]", key));
    spans.push(Span::styled(
        if compact {
            if app.paused {
                "Run"
            } else {
                "Pause"
            }
        } else if app.paused {
            " Resume"
        } else {
            " Pause"
        },
        lbl,
    ));

    if gpu_count >= 2 && area.width >= 118 {
        let tot_used: f64 = snapshot.gpus.iter().map(|g| g.vram_used_gib()).sum();
        let tot_cap: f64 = snapshot.gpus.iter().map(|g| g.vram_total_gib()).sum();
        let tot_pwr: f32 = snapshot.gpus.iter().filter_map(|g| g.power_watts).sum();
        spans.push(Span::styled("  │ ", Style::default().fg(theme.border)));
        spans.push(Span::styled(
            format!("Cluster: {tot_used:.1}/{tot_cap:.1}G · {tot_pwr:.0}W"),
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(theme.bg)),
        area,
    );
}

/// Render an informative centered screen when zero AMD GPUs are detected on the host.
pub fn render_no_gpu_screen(frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage(32),
            Constraint::Length(7),
            Constraint::Percentage(32),
        ])
        .split(area);

    let msg = vec![
        Line::from(Span::styled(
            "No AMD GPU (vendor 0x1002) with sysfs VRAM telemetry detected",
            Style::default()
                .fg(theme.core_heavy_low.to_color())
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Run with `--demo` (or `--demo --demo-gpus 4`) to launch the interactive simulator.",
            Style::default().fg(theme.text),
        )),
        Line::from(Span::styled(
            "Press `q` or `Ctrl+C` to exit.",
            Style::default().fg(theme.text_muted),
        )),
    ];

    let card = Paragraph::new(msg)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(theme.border_focused))
                .style(Style::default().bg(theme.panel_bg))
                .title(" amd-hextop "),
        );

    frame.render_widget(card, chunks[1]);
}
