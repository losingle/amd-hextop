//! 3-Layer Concentric Hybrid Honeycomb renderer supporting both:
//! 1. Compact TrueColor Glyph Grid (`2 cols x 1 row`, odd rows offset `+1 col`)
//! 2. High-Res Braille Vector Canvas (`ratatui::widgets::canvas::Canvas`, `Marker::Braille`)

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{Canvas, Line as CanvasLine};
use ratatui::widgets::{Block, BorderType, Borders, Widget};

use crate::collector::GpuSnapshot;
use crate::hex::{pointy_hex_vertices, HexCell};
use crate::state::{fan_rotor_glyph, CellFlash, GpuVisualState, RenderMode};
use crate::ui::theme::{Rgb, Theme};

/// Uniform pointy-top glyph vocabulary so every hexagonal cell shares the
/// exact same geometric center, orientation, and font baseline.
const GLYPH_FILLED: char = '⬢';
const GLYPH_PEAK_OR_FLASH: char = '◈';
const GLYPH_HOLLOW: char = '⬡';

/// Resolved visual appearance of a single hex cell for the current frame.
#[derive(Copy, Clone, Debug)]
struct CellVisual {
    glyph: char,
    color: Rgb,
    filled: bool,
    bold: bool,
}

/// Widget rendering the complete 3-layer concentric honeycomb for one GPU.
pub struct HoneycombWidget<'a> {
    pub gpu: &'a GpuSnapshot,
    pub visual: &'a GpuVisualState,
    pub theme: &'a Theme,
    pub mode: RenderMode,
    pub focused: bool,
    pub paused: bool,
    pub demo_phase: Option<&'a str>,
}

impl<'a> HoneycombWidget<'a> {
    /// Render the outer rounded GPU card frame (identity title, cooling fan badge,
    /// and renderer mode indicator), returning its inner `Rect`.
    pub fn render_frame(&self, area: Rect, buf: &mut Buffer) -> Rect {
        if area.width < 3 || area.height < 3 {
            return Rect::default();
        }

        let border_color = if self.focused {
            self.theme.border_focused
        } else {
            self.theme.border
        };

        let mode_badge = format!(" {} ", self.mode.label());
        let cooling_badge = self.build_cooling_badge(area.width);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_color).bg(self.theme.panel_bg))
            .style(Style::default().bg(self.theme.panel_bg))
            .title(self.build_title(area.width))
            .title_bottom(cooling_badge.left_aligned())
            .title_bottom(
                Line::from(Span::styled(
                    mode_badge,
                    Style::default().fg(self.theme.text_muted),
                ))
                .right_aligned(),
            );

        let inner = block.inner(area);
        block.render(area, buf);
        inner
    }

    /// Render only the honeycomb visualization inside a pre-allocated inner `Rect`
    /// (used by unified multi-GPU cockpit tiles to avoid nested double borders).
    pub fn render_inner(&self, inner: Rect, buf: &mut Buffer) {
        match self.mode {
            RenderMode::CompactGlyph => self.render_compact_glyph(inner, buf),
            RenderMode::BrailleCanvas => self.render_braille_canvas(inner, buf),
        }
    }

    fn build_title(&self, area_width: u16) -> Line<'a> {
        let cu_suffix = if self.gpu.cu_estimated { "~" } else { "" };
        let card_label = if area_width >= 56 {
            format!(
                " {} | {} | {} CU{} | {:.1} GiB ",
                capitalize_card(&self.gpu.card_name),
                self.gpu.model_name,
                self.gpu.cu_count,
                cu_suffix,
                self.gpu.vram_total_gib(),
            )
        } else if area_width >= 38 {
            format!(
                " {} | {} | {}CU ",
                capitalize_card(&self.gpu.card_name),
                compact_model_name(&self.gpu.model_name),
                self.gpu.cu_count,
            )
        } else {
            format!(
                " {} · {}CU · {:.0}G ",
                capitalize_card(&self.gpu.card_name),
                self.gpu.cu_count,
                self.gpu.vram_total_gib(),
            )
        };

        let mut spans = vec![Span::styled(
            card_label,
            Style::default()
                .fg(self.theme.title)
                .add_modifier(Modifier::BOLD),
        )];

        if let Some(phase) = self.demo_phase {
            if area_width >= 58 {
                spans.push(Span::styled(
                    format!("[{phase}] "),
                    Style::default()
                        .fg(self.theme.accent)
                        .add_modifier(Modifier::BOLD),
                ));
            }
        }

        if self.paused {
            spans.push(Span::styled(
                "[PAUSED] ",
                Style::default()
                    .fg(self.theme.core_heavy_low.to_color())
                    .add_modifier(Modifier::BOLD),
            ));
        }

        Line::from(spans)
    }

    fn evaluate_cu_cell(&self, cell: &HexCell) -> CellVisual {
        let gpu_busy = self.gpu.gpu_busy_percent.unwrap_or(0);
        let gfx_frac = f64::from(gpu_busy) / 100.0;
        let freq = 0.85 + 0.45 * gfx_frac;
        // Blend hexagonal ring index with Euclidean distance so pulse fronts
        // expand outward as crisp concentric hexagonal crystal waves.
        let hex_wave_dist = 0.65 * f64::from(cell.coord.ring()) + 0.35 * cell.radial_dist;
        // Quantize pulse wave to 16 smooth levels so idle/slow-breathing CU cells
        // avoid re-emitting redundant 24-byte TrueColor ANSI diffs on every 30 FPS tick.
        let raw_wave = (self.visual.core_phase - hex_wave_dist * freq).sin() as f32;
        let wave = (raw_wave * 8.0).round() / 8.0;
        let amp = 0.14 + 0.30 * (gfx_frac as f32);
        // Subtle reactor center glow: inner rings run slightly warmer than the CU rim.
        let r_cu = self.visual.layout.r_cu.max(1) as f32;
        let core_depth = (1.0 - (cell.coord.ring() as f32 / r_cu).clamp(0.0, 1.0)) * 0.14;
        let color =
            self.theme
                .core_color(gpu_busy, self.gpu.junction_temp_c, wave * amp + core_depth);

        let is_peak = wave > 0.74 && gpu_busy >= 20;
        CellVisual {
            glyph: if is_peak {
                GLYPH_PEAK_OR_FLASH
            } else {
                GLYPH_FILLED
            },
            color,
            filled: true,
            bold: is_peak || gpu_busy >= 85,
        }
    }

    fn evaluate_bus_cell(&self, idx: usize, bus_len: usize) -> CellVisual {
        if bus_len == 0 {
            return CellVisual {
                glyph: GLYPH_HOLLOW,
                color: self.theme.bus_idle,
                filled: false,
                bold: false,
            };
        }

        let bus_f = bus_len as f64;
        let Some(mem_busy) = self.gpu.mem_busy_percent else {
            // Card does not expose `mem_busy_percent` (e.g. iGPU):
            // 3-fold C3 symmetric soft orbiting beacons around the floating moat.
            let spacing = bus_f / 3.0;
            let mut max_glow = 0.0_f32;
            for p in 0..3 {
                let head = (self.visual.bus_phase + (p as f64) * spacing).rem_euclid(bus_f);
                let behind = circular_behind(head, idx as f64, bus_f);
                if behind < 1.8 {
                    let g = ((1.0 - behind / 1.8) as f32) * 0.45;
                    max_glow = max_glow.max(g);
                }
            }
            let color = self.theme.bus_idle.lerp(self.theme.bus_tail, max_glow);
            return CellVisual {
                glyph: if max_glow > 0.25 {
                    GLYPH_FILLED
                } else {
                    GLYPH_HOLLOW
                },
                color,
                filled: max_glow > 0.25,
                bold: false,
            };
        };

        // Strictly preserve hexagonal rotational symmetry (C3 or C6):
        // since bus_len = 6 * bus_ring, 3 and 6 always divide bus_len evenly!
        let frac = f64::from(mem_busy) / 100.0;
        let packet_count: usize = if mem_busy < 20 {
            3
        } else if mem_busy >= 82 && bus_len >= 36 && bus_len.is_multiple_of(12) {
            12
        } else {
            6
        };
        let max_tail = (bus_f / (packet_count as f64)) * 0.72;
        let tail_len = (1.3 + 2.8 * frac).min(max_tail);
        let spacing = bus_f / (packet_count as f64);

        let mut max_glow = 0.0_f32;
        for p in 0..packet_count {
            let head = (self.visual.bus_phase + (p as f64) * spacing).rem_euclid(bus_f);
            let behind = circular_behind(head, idx as f64, bus_f);
            if behind < tail_len {
                let g = (1.0 - behind / tail_len).powf(1.45) as f32;
                if g > max_glow {
                    max_glow = g;
                }
            }
        }

        let activity_floor = if mem_busy == 0 {
            0.52
        } else {
            0.74 + 0.26 * (frac as f32)
        };
        let glow = (max_glow * activity_floor).clamp(0.0, 1.0);

        if glow > 0.16 {
            let color = if glow > 0.65 {
                self.theme
                    .bus_tail
                    .lerp(self.theme.bus_head, (glow - 0.65) / 0.35)
            } else {
                self.theme.bus_idle.lerp(self.theme.bus_tail, glow / 0.65)
            };
            CellVisual {
                glyph: if glow > 0.76 && mem_busy >= 15 {
                    GLYPH_PEAK_OR_FLASH
                } else {
                    GLYPH_FILLED
                },
                color,
                filled: true,
                bold: glow > 0.72,
            }
        } else {
            CellVisual {
                glyph: GLYPH_HOLLOW,
                color: self.theme.bus_idle,
                filled: false,
                bold: false,
            }
        }
    }

    fn evaluate_vram_cell(&self, idx: usize) -> CellVisual {
        let Some(state) = self.visual.shell.cells.get(idx) else {
            return CellVisual {
                glyph: GLYPH_HOLLOW,
                color: self.theme.vram_free,
                filled: false,
                bold: false,
            };
        };

        match (state.owner_pid, state.flash) {
            (Some(pid), CellFlash::Alloc { .. }) => {
                let s = state.flash.strength();
                let base = self.theme.process_color(pid, pid == 0);
                let color = base.lerp(self.theme.alloc_flash, s.powf(0.75));
                CellVisual {
                    glyph: if s > 0.45 {
                        GLYPH_PEAK_OR_FLASH
                    } else {
                        GLYPH_FILLED
                    },
                    color,
                    filled: true,
                    bold: s > 0.35,
                }
            }
            (Some(pid), _) => CellVisual {
                glyph: GLYPH_FILLED,
                color: self.theme.process_color(pid, pid == 0),
                filled: true,
                bold: false,
            },
            (None, CellFlash::FreeEmber { .. }) => {
                let s = state.flash.strength();
                let color = self.theme.vram_free.lerp(self.theme.free_ember, s);
                CellVisual {
                    glyph: GLYPH_HOLLOW,
                    color,
                    filled: false,
                    bold: s > 0.55,
                }
            }
            (None, _) => CellVisual {
                glyph: GLYPH_HOLLOW,
                color: self.theme.vram_free,
                filled: false,
                bold: false,
            },
        }
    }

    fn render_compact_glyph(&self, inner: Rect, buf: &mut Buffer) {
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let layout = &self.visual.layout;
        // Reserve 1 bottom row for the subtle glyph legend when viewport is tall enough.
        let show_footer = inner.height >= 6 && inner.width >= 26;
        let canvas_height = if show_footer {
            inner.height.saturating_sub(1)
        } else {
            inner.height
        };

        let center_x = i32::from(inner.x) + i32::from(inner.width) / 2;
        let center_y = i32::from(inner.y) + i32::from(canvas_height) / 2;

        let min_x = i32::from(inner.x);
        let max_x = i32::from(inner.x) + i32::from(inner.width);
        let min_y = i32::from(inner.y);
        let max_y = i32::from(inner.y) + i32::from(canvas_height);

        let mut clipped = false;

        let mut draw_cell = |cell: &HexCell, vis: CellVisual| {
            let (cx, cy) = cell.compact_pos();
            let sx = center_x + cx;
            let sy = center_y + cy;
            if sx < min_x || sx >= max_x || sy < min_y || sy >= max_y {
                clipped = true;
                return;
            }
            let target = &mut buf[(sx as u16, sy as u16)];
            target.set_char(vis.glyph);
            let mut style = Style::default()
                .fg(vis.color.to_color())
                .bg(self.theme.panel_bg);
            if vis.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            target.set_style(style);
        };

        // 1. Inner Core: Physical CUs
        for cell in &layout.cu_cells {
            let vis = self.evaluate_cu_cell(cell);
            draw_cell(cell, vis);
        }

        // 2. Middle Isolation Ring: UMC Bus
        let bus_len = layout.bus_cells.len();
        for (idx, cell) in layout.bus_cells.iter().enumerate() {
            let vis = self.evaluate_bus_cell(idx, bus_len);
            draw_cell(cell, vis);
        }

        // 3. Outer Shell: VRAM Capacity Matrix
        for (idx, cell) in layout.vram_cells.iter().enumerate() {
            let vis = self.evaluate_vram_cell(idx);
            draw_cell(cell, vis);
        }

        // Subtle footer legend & clipping badge (never overlapping).
        if show_footer {
            let footer_y = inner.y + inner.height - 1;
            let badge = if clipped {
                if inner.width >= 64 {
                    Some("[CLIPPED · 'g' zoom / 'v' Braille]")
                } else {
                    Some("[CLIP · 'g']")
                }
            } else {
                None
            };
            let badge_len = badge.map(|b| b.chars().count() as u16).unwrap_or(0);
            let max_legend_width = if badge_len > 0 {
                inner.width.saturating_sub(badge_len + 3)
            } else {
                inner.width.saturating_sub(2)
            };

            let legend = if max_legend_width >= 44 {
                "⬢ Active CU/Bus/VRAM   ◈ Pulse/Flash   ⬡ Free"
            } else if max_legend_width >= 30 {
                "⬢ Active   ◈ Pulse   ⬡ Free"
            } else {
                "⬢ Active  ◈ Peak  ⬡ Free"
            };
            if max_legend_width > 0 {
                buf.set_stringn(
                    inner.x.saturating_add(1),
                    footer_y,
                    legend,
                    usize::from(max_legend_width),
                    Style::default()
                        .fg(self.theme.text_muted)
                        .bg(self.theme.panel_bg),
                );
            }

            if let Some(badge_str) = badge {
                if inner.width > badge_len + 2 {
                    let bx = inner.x + inner.width - badge_len - 1;
                    buf.set_stringn(
                        bx,
                        footer_y,
                        badge_str,
                        usize::from(badge_len),
                        Style::default()
                            .fg(self.theme.core_heavy_low.to_color())
                            .bg(self.theme.panel_bg)
                            .add_modifier(Modifier::BOLD),
                    );
                }
            }
        } else if clipped && inner.width >= 8 {
            let badge = "[CLIP]";
            let bx = inner.x + inner.width.saturating_sub(badge.len() as u16);
            buf.set_stringn(
                bx,
                inner.y + inner.height.saturating_sub(1),
                badge,
                badge.len(),
                Style::default()
                    .fg(self.theme.core_heavy_low.to_color())
                    .bg(self.theme.panel_bg),
            );
        }
    }

    fn render_braille_canvas(&self, inner: Rect, buf: &mut Buffer) {
        if inner.width < 2 || inner.height < 2 {
            return;
        }

        let layout = &self.visual.layout;

        // Each terminal cell is ~1:2 (w:h) and Braille has 2x4 subpixels per cell,
        // making subpixels nearly square: pixel_aspect = (2*w)/(4*h) = w/(2*h).
        let pixel_aspect = f64::from(inner.width) / (2.0 * f64::from(inner.height));
        let world_aspect = layout.world_half_extent_x / layout.world_half_extent_y;

        let (half_x, half_y) = if pixel_aspect >= world_aspect {
            let hy = layout.world_half_extent_y * 1.04;
            (hy * pixel_aspect, hy)
        } else {
            let hx = layout.world_half_extent_x * 1.04;
            (hx, hx / pixel_aspect)
        };

        // Precompute cell visuals once outside the Canvas closure.
        let mut draw_list: Vec<(f64, f64, CellVisual)> = Vec::with_capacity(
            layout.cu_cells.len() + layout.bus_cells.len() + layout.vram_cells.len(),
        );

        for cell in &layout.cu_cells {
            draw_list.push((cell.world_x, cell.world_y, self.evaluate_cu_cell(cell)));
        }
        let bus_len = layout.bus_cells.len();
        for (idx, cell) in layout.bus_cells.iter().enumerate() {
            draw_list.push((
                cell.world_x,
                cell.world_y,
                self.evaluate_bus_cell(idx, bus_len),
            ));
        }
        for (idx, cell) in layout.vram_cells.iter().enumerate() {
            draw_list.push((cell.world_x, cell.world_y, self.evaluate_vram_cell(idx)));
        }

        let panel_bg = self.theme.panel_bg;
        let canvas = Canvas::default()
            .background_color(panel_bg)
            .marker(Marker::Braille)
            .x_bounds([-half_x, half_x])
            .y_bounds([-half_y, half_y])
            .paint(move |ctx| {
                for &(wx, wy, vis) in &draw_list {
                    let color = vis.color.to_color();
                    let outer = pointy_hex_vertices(wx, wy, 0.88);
                    for i in 0..6 {
                        let (x1, y1) = outer[i];
                        let (x2, y2) = outer[(i + 1) % 6];
                        ctx.draw(&CanvasLine {
                            x1,
                            y1,
                            x2,
                            y2,
                            color,
                        });
                    }
                    if vis.filled {
                        let inner_hex = pointy_hex_vertices(wx, wy, 0.44);
                        for i in 0..6 {
                            let (x1, y1) = inner_hex[i];
                            let (x2, y2) = inner_hex[(i + 1) % 6];
                            ctx.draw(&CanvasLine {
                                x1,
                                y1,
                                x2,
                                y2,
                                color,
                            });
                        }
                    }
                }
            });

        canvas.render(inner, buf);
    }
}

impl Widget for HoneycombWidget<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let inner = self.render_frame(area, buf);
        self.render_inner(inner, buf);
    }
}

fn compact_model_name(name: &str) -> String {
    let trimmed = name
        .trim_start_matches("AMD ")
        .trim_start_matches("Radeon ");
    if trimmed.chars().count() <= 16 {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(15).collect();
        s.push('…');
        s
    }
}

impl<'a> HoneycombWidget<'a> {
    fn build_cooling_badge(&self, area_width: u16) -> Line<'a> {
        let rotor = fan_rotor_glyph(
            self.visual.fan_phase,
            self.gpu.fan_rpm,
            self.gpu.fan_percent,
        );
        let fan_color = self.theme.fan_color(self.gpu.fan_percent, self.gpu.fan_rpm);

        let fan_text = match (self.gpu.fan_rpm, self.gpu.fan_percent) {
            (Some(rpm), Some(pct)) => {
                if area_width >= 42 {
                    format!(" FAN {rpm} RPM ({pct}%) ")
                } else {
                    format!(" {rpm}r {pct}% ")
                }
            }
            (Some(rpm), None) => format!(" FAN {rpm} RPM "),
            (None, Some(pct)) => format!(" FAN {pct}% "),
            (None, None) => " FAN Passive ".to_string(),
        };

        let mut spans = vec![
            Span::raw(" "),
            Span::styled(
                rotor.to_string(),
                Style::default().fg(fan_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(fan_text, Style::default().fg(fan_color)),
        ];

        if area_width >= 54 {
            if let Some(mem_t) = self.gpu.mem_temp_c {
                spans.push(Span::styled(
                    "· MEM ",
                    Style::default().fg(self.theme.text_muted),
                ));
                spans.push(Span::styled(
                    format!("{mem_t:.0}°C "),
                    Style::default()
                        .fg(self.theme.temp_color(mem_t))
                        .add_modifier(Modifier::BOLD),
                ));
            }
        }

        Line::from(spans)
    }
}

/// Shortest clockwise distance behind `head` on a ring of length `len`.
#[inline]
fn circular_behind(head: f64, pos: f64, len: f64) -> f64 {
    (head - pos).rem_euclid(len)
}

fn capitalize_card(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => "Card".to_string(),
    }
}
