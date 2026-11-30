//! Top-level responsive UI layout dispatcher:
//! - Single-GPU (or zoomed focus via `z`/`s`): 68% Honeycomb + 32% Telemetry/Trend/Process sidebar
//! - Multi-GPU (default when 2..=4 GPUs exist): Unified single-screen cockpit showing ALL GPUs
//!   simultaneously (2 GPUs side-by-side; 3–4 GPUs in a 2×2 quadrant grid, with 3-GPU hosts
//!   populating the 4th quadrant with a live Cluster Summary & Active GPU Inspector).

pub mod cpu;
pub mod format;
pub mod honeycomb;
pub mod hud;
pub mod sparkline;
pub mod theme;
pub mod tile;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use ratatui::widgets::Block;
use ratatui::Frame;

use crate::collector::SystemSnapshot;
use crate::state::AppState;
use crate::ui::cpu::render_cpu_deck;
use crate::ui::honeycomb::HoneycombWidget;
use crate::ui::hud::{
    render_no_gpu_screen, render_process_legend, render_status_bar, render_telemetry_hud,
    render_trend_panel,
};
use crate::ui::theme::Theme;
use crate::ui::tile::{render_cluster_inspector, render_compact_strip, render_tile_sidebar};

/// Render one complete frame of `amd-hextop`.
pub fn render(frame: &mut Frame<'_>, snapshot: &SystemSnapshot, app: &AppState) {
    let theme = Theme::for_id(app.theme);
    let area = frame.area();

    // Fill entire terminal area with themed obsidian/charcoal/emerald backdrop.
    frame.render_widget(Block::default().style(Style::default().bg(theme.bg)), area);

    if area.width < 12 || area.height < 6 {
        return;
    }

    let show_cpu_deck = app.show_cpu && area.height >= 20 && area.width >= 40;
    let (cpu_area, main_area, status_area) = if show_cpu_deck {
        let root = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(4),
                Constraint::Min(10),
                Constraint::Length(1),
            ])
            .split(area);
        (Some(root[0]), root[1], root[2])
    } else {
        let root = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(5), Constraint::Length(1)])
            .split(area);
        (None, root[0], root[1])
    };

    if let Some(c_area) = cpu_area {
        render_cpu_deck(frame, c_area, &snapshot.cpu, &app.cpu_history, &theme);
    }

    if snapshot.gpus.is_empty() {
        render_no_gpu_screen(frame, main_area, &theme);
        render_status_bar(frame, status_area, snapshot, app, &theme);
        return;
    }

    if snapshot.gpus.len() == 1 || app.single_focus {
        render_single_view(frame, main_area, snapshot, app, &theme);
    } else {
        render_unified_multi_gpu_view(frame, main_area, snapshot, app, &theme);
    }

    render_status_bar(frame, status_area, snapshot, app, &theme);
}

fn render_single_view(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &SystemSnapshot,
    app: &AppState,
    theme: &Theme,
) {
    let gpu_idx = app.active_gpu.min(snapshot.gpus.len().saturating_sub(1));
    let gpu = &snapshot.gpus[gpu_idx];
    let Some(visual) = app.gpu_visuals.get(&gpu.pci_slot) else {
        return;
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(68), Constraint::Percentage(32)])
        .split(area);

    let honeycomb = HoneycombWidget {
        gpu,
        visual,
        theme,
        mode: app.render_mode,
        focused: true,
        paused: app.paused,
        demo_phase: snapshot.demo_phase.as_deref(),
    };
    frame.render_widget(honeycomb, cols[0]);

    // Responsive 3-panel right sidebar:
    // 1. Telemetry HUD (VRAM, GFX, UMC, PWR, FAN, TEMP, CLK, HEX)
    // 2. Thermal & Power History Braille micro-line charts
    // 3. Scrollable VRAM Processes legend
    let (hud_height, trend_height) = if cols[1].height >= 31 {
        (13, 8)
    } else if cols[1].height >= 23 {
        (10, 6)
    } else {
        (9, 0)
    };

    if trend_height > 0 {
        let right_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(hud_height),
                Constraint::Length(trend_height),
                Constraint::Min(4),
            ])
            .split(cols[1]);

        render_telemetry_hud(frame, right_rows[0], gpu, visual, app, theme);
        render_trend_panel(frame, right_rows[1], gpu, visual, theme);
        render_process_legend(frame, right_rows[2], gpu, visual, app, theme);
    } else {
        let right_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(hud_height), Constraint::Min(4)])
            .split(cols[1]);

        render_telemetry_hud(frame, right_rows[0], gpu, visual, app, theme);
        render_process_legend(frame, right_rows[1], gpu, visual, app, theme);
    }
}

/// Unified single-screen layout displaying up to 4 GPUs simultaneously:
/// - 2 GPUs: 2×1 side-by-side cockpit cards
/// - 3 GPUs: 2×2 quadrant grid (3 live GPU tiles + 1 Cluster Summary & Active Inspector tile)
/// - 4+ GPUs: 2×2 quadrant grid showing 4 live GPU tiles at once (paged by `Tab` if >4 GPUs)
fn render_unified_multi_gpu_view(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &SystemSnapshot,
    app: &AppState,
    theme: &Theme,
) {
    let n = snapshot.gpus.len();

    if n == 2 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(area);
        render_gpu_cockpit_tile(frame, cols[0], snapshot, 0, app, theme);
        render_gpu_cockpit_tile(frame, cols[1], snapshot, 1, app, theme);
        return;
    }

    // 3 or 4+ GPUs -> unified 2×2 quadrant grid on one screen.
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);
    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[0]);
    let bot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[1]);

    let quadrants = [top_cols[0], top_cols[1], bot_cols[0], bot_cols[1]];

    if n == 3 {
        render_gpu_cockpit_tile(frame, quadrants[0], snapshot, 0, app, theme);
        render_gpu_cockpit_tile(frame, quadrants[1], snapshot, 1, app, theme);
        render_gpu_cockpit_tile(frame, quadrants[2], snapshot, 2, app, theme);
        render_cluster_inspector(frame, quadrants[3], snapshot, app, theme);
    } else {
        // Page window of 4 GPUs so even >4 GPU hosts remain fully reachable via Tab.
        let page_start = (app.active_gpu / 4) * 4;
        for (slot, &rect) in quadrants.iter().enumerate() {
            let gpu_idx = page_start + slot;
            if gpu_idx < n {
                render_gpu_cockpit_tile(frame, rect, snapshot, gpu_idx, app, theme);
            }
        }
    }
}

/// Self-contained single-GPU cockpit tile used inside 2-GPU / 3-GPU / 4-GPU screens.
///
/// Automatically picks the highest-utilization internal arrangement:
/// - Wide tile (`inner.width >= 36` and aspect >= 2.0): Left Honeycomb + `│` + Right Telemetry/Trends/Procs
/// - Tall/square tile: Top Honeycomb + `─` + Bottom Compact Telemetry/Trends/Procs
fn render_gpu_cockpit_tile(
    frame: &mut Frame<'_>,
    area: Rect,
    snapshot: &SystemSnapshot,
    gpu_idx: usize,
    app: &AppState,
    theme: &Theme,
) {
    let gpu = &snapshot.gpus[gpu_idx];
    let Some(visual) = app.gpu_visuals.get(&gpu.pci_slot) else {
        return;
    };
    let focused = app.active_gpu == gpu_idx;

    let honeycomb = HoneycombWidget {
        gpu,
        visual,
        theme,
        mode: app.render_mode,
        focused,
        paused: app.paused,
        demo_phase: if gpu_idx == 0 {
            snapshot.demo_phase.as_deref()
        } else {
            None
        },
    };

    let inner = honeycomb.render_frame(area, frame.buffer_mut());
    if inner.width < 8 || inner.height < 4 {
        return;
    }

    let horizontal_split =
        inner.width >= 36 && f32::from(inner.width) >= f32::from(inner.height) * 1.95;

    if horizontal_split {
        let side_w = ((f32::from(inner.width) * 0.40).round() as u16).clamp(16, 42);
        let hex_w = inner.width.saturating_sub(side_w + 1);
        let hex_rect = Rect::new(inner.x, inner.y, hex_w, inner.height);
        let sep_x = inner.x + hex_w;
        let side_rect = Rect::new(sep_x + 1, inner.y, side_w, inner.height);

        honeycomb.render_inner(hex_rect, frame.buffer_mut());

        // Crisp 1-col vertical divider inside the tile frame.
        let buf = frame.buffer_mut();
        for y in inner.y..inner.y + inner.height {
            let cell = &mut buf[(sep_x, y)];
            cell.set_char('│');
            cell.set_style(Style::default().fg(theme.border).bg(theme.panel_bg));
        }

        render_tile_sidebar(frame, side_rect, gpu, visual, theme);
    } else {
        let strip_h: u16 = if inner.height >= 26 {
            5
        } else if inner.height >= 16 {
            4
        } else if inner.height >= 10 {
            2
        } else {
            0
        };

        if strip_h == 0 {
            honeycomb.render_inner(inner, frame.buffer_mut());
            return;
        }

        let hex_h = inner.height.saturating_sub(strip_h + 1);
        let hex_rect = Rect::new(inner.x, inner.y, inner.width, hex_h);
        let sep_y = inner.y + hex_h;
        let strip_rect = Rect::new(inner.x, sep_y + 1, inner.width, strip_h);

        honeycomb.render_inner(hex_rect, frame.buffer_mut());

        // Crisp 1-row horizontal divider inside the tile frame.
        let buf = frame.buffer_mut();
        for x in inner.x..inner.x + inner.width {
            let cell = &mut buf[(x, sep_y)];
            cell.set_char('─');
            cell.set_style(Style::default().fg(theme.border).bg(theme.panel_bg));
        }

        render_compact_strip(frame, strip_rect, gpu, visual, theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    use crate::collector::demo::DemoSimulator;
    use crate::state::{Granularity, RenderMode, ThemeId};

    #[test]
    fn render_succeeds_across_1_to_4_gpus_and_32_to_256_cpu_threads() {
        let sizes = [(80, 24), (120, 40), (200, 55), (20, 8)];
        let modes = [RenderMode::CompactGlyph, RenderMode::BrailleCanvas];
        let themes = [
            ThemeId::CyberReactor,
            ThemeId::IndustrialAmber,
            ThemeId::MatrixEmerald,
        ];

        for &(gpu_count, cpu_threads) in &[(1, 32), (2, 64), (3, 128), (4, 256)] {
            let sim = DemoSimulator::new(gpu_count, cpu_threads);
            let snapshot = sim.sample();

            for &(w, h) in &sizes {
                for &mode in &modes {
                    for &theme_id in &themes {
                        for &zoom in &[false, true] {
                            let backend = TestBackend::new(w, h);
                            let mut terminal = Terminal::new(backend).unwrap();
                            let mut app = AppState::new(Granularity::Mib128);
                            app.render_mode = mode;
                            app.theme = theme_id;
                            app.single_focus = zoom;
                            app.update(&snapshot, Duration::from_millis(33));
                            let snap2 = sim.sample();
                            app.update(&snap2, Duration::from_millis(33));

                            terminal
                                .draw(|f| render(f, &snap2, &app))
                                .expect("frame draw must not panic");
                        }
                    }
                }
            }
        }
    }
}
