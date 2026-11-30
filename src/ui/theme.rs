//! TrueColor (24-bit RGB) themes and color interpolation helpers for `amd-hextop`.

use ratatui::style::Color;

use crate::state::{pid_palette_index, ThemeId};

/// Simple 24-bit RGB tuple supporting smooth interpolation and luminance modulation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    #[inline]
    pub const fn to_color(self) -> Color {
        Color::Rgb(self.0, self.1, self.2)
    }

    /// Linearly interpolate between `self` (`t = 0.0`) and `other` (`t = 1.0`).
    #[inline]
    pub fn lerp(self, other: Rgb, t: f32) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let r = f32::from(self.0) + (f32::from(other.0) - f32::from(self.0)) * t;
        let g = f32::from(self.1) + (f32::from(other.1) - f32::from(self.1)) * t;
        let b = f32::from(self.2) + (f32::from(other.2) - f32::from(self.2)) * t;
        Rgb(r.round() as u8, g.round() as u8, b.round() as u8)
    }

    /// Scale brightness while preserving hue; values `> 1.0` add subtle white bloom.
    #[inline]
    pub fn modulate(self, factor: f32) -> Rgb {
        let factor = factor.clamp(0.15, 1.8);
        if factor <= 1.0 {
            Rgb(
                (f32::from(self.0) * factor).round() as u8,
                (f32::from(self.1) * factor).round() as u8,
                (f32::from(self.2) * factor).round() as u8,
            )
        } else {
            let boost = (factor - 1.0).min(0.8);
            let scaled = Rgb(
                (f32::from(self.0) * factor).min(255.0).round() as u8,
                (f32::from(self.1) * factor).min(255.0).round() as u8,
                (f32::from(self.2) * factor).min(255.0).round() as u8,
            );
            scaled.lerp(Rgb(255, 255, 255), boost * 0.35)
        }
    }
}

/// Complete TrueColor visual theme.
#[derive(Copy, Clone, Debug)]
pub struct Theme {
    pub bg: Color,
    pub panel_bg: Color,
    pub border: Color,
    pub border_focused: Color,
    pub title: Color,
    pub text: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub gauge_track: Color,

    // Inner core (CU reactor) thermal/load gradient anchors.
    pub core_idle_low: Rgb,
    pub core_idle_high: Rgb,
    pub core_mod_low: Rgb,
    pub core_mod_high: Rgb,
    pub core_heavy_low: Rgb,
    pub core_heavy_high: Rgb,

    // Middle isolation ring (UMC memory bandwidth bus).
    pub bus_idle: Rgb,
    pub bus_tail: Rgb,
    pub bus_head: Rgb,

    // Outer shell (VRAM matrix) & delta flashes.
    pub alloc_flash: Rgb,
    pub free_ember: Rgb,
    pub vram_free: Rgb,
    pub system_vram: Rgb,
    pub process_palette: &'static [Rgb],
}

const CYBER_PALETTE: &[Rgb] = &[
    Rgb(0, 212, 255),   // Electric Cyan
    Rgb(255, 78, 172),  // Neon Magenta
    Rgb(72, 245, 138),  // Cyber Mint
    Rgb(255, 196, 54),  // Solar Gold
    Rgb(168, 114, 255), // Ultraviolet
    Rgb(255, 118, 72),  // Coral Flame
    Rgb(64, 224, 208),  // Turquoise
    Rgb(186, 255, 76),  // Acid Chartreuse
    Rgb(102, 160, 255), // Azure Glow
    Rgb(255, 128, 226), // Orchid Pink
    Rgb(46, 204, 160),  // Seafoam Neon
    Rgb(255, 158, 92),  // Tangerine
    Rgb(142, 148, 255), // Periwinkle
    Rgb(255, 92, 118),  // Crimson Rose
];

const AMBER_PALETTE: &[Rgb] = &[
    Rgb(255, 198, 74),  // Phosphor Gold
    Rgb(235, 128, 52),  // Burnished Copper
    Rgb(196, 162, 78),  // Brass Ochre
    Rgb(255, 152, 92),  // Warm Apricot
    Rgb(168, 186, 98),  // Industrial Olive
    Rgb(224, 102, 66),  // Forge Rust
    Rgb(245, 222, 148), // Vintage Cream
    Rgb(178, 122, 68),  // Cast Bronze
    Rgb(132, 174, 138), // Patina Sage
    Rgb(255, 172, 42),  // Amber Signal
    Rgb(210, 148, 112), // Terracotta
    Rgb(188, 198, 122), // Khaki Glow
];

const MATRIX_PALETTE: &[Rgb] = &[
    Rgb(56, 242, 122),  // Matrix Emerald
    Rgb(40, 224, 198),  // Cyber Teal
    Rgb(166, 255, 78),  // Phosphor Lime
    Rgb(98, 255, 178),  // Bright Mint
    Rgb(222, 238, 86),  // Signal Yellow-Green
    Rgb(34, 196, 136),  // Deep Jade
    Rgb(124, 232, 212), // Ice Seafoam
    Rgb(198, 255, 132), // Pale Chartreuse
    Rgb(52, 184, 92),   // Forest Neon
    Rgb(118, 212, 255), // Cyan Terminal
    Rgb(148, 232, 82),  // Moss Glow
    Rgb(84, 242, 156),  // Spring Matrix
];

impl Theme {
    pub const fn for_id(id: ThemeId) -> Self {
        match id {
            ThemeId::CyberReactor => Self {
                bg: Color::Rgb(10, 12, 19),
                panel_bg: Color::Rgb(14, 18, 28),
                border: Color::Rgb(46, 58, 86),
                border_focused: Color::Rgb(0, 216, 255),
                title: Color::Rgb(215, 236, 255),
                text: Color::Rgb(218, 226, 242),
                text_muted: Color::Rgb(118, 132, 162),
                accent: Color::Rgb(0, 216, 255),
                gauge_track: Color::Rgb(30, 38, 56),

                core_idle_low: Rgb(36, 92, 118),
                core_idle_high: Rgb(56, 152, 188),
                core_mod_low: Rgb(44, 134, 255),
                core_mod_high: Rgb(164, 72, 255),
                core_heavy_low: Rgb(255, 164, 28),
                core_heavy_high: Rgb(255, 42, 76),

                bus_idle: Rgb(42, 82, 108),
                bus_tail: Rgb(32, 178, 238),
                bus_head: Rgb(185, 252, 255),

                alloc_flash: Rgb(230, 255, 255),
                free_ember: Rgb(224, 92, 34),
                vram_free: Rgb(48, 55, 70),
                system_vram: Rgb(114, 126, 146),
                process_palette: CYBER_PALETTE,
            },
            ThemeId::IndustrialAmber => Self {
                bg: Color::Rgb(15, 12, 9),
                panel_bg: Color::Rgb(22, 18, 13),
                border: Color::Rgb(92, 68, 34),
                border_focused: Color::Rgb(255, 190, 58),
                title: Color::Rgb(255, 224, 152),
                text: Color::Rgb(242, 222, 184),
                text_muted: Color::Rgb(148, 122, 82),
                accent: Color::Rgb(255, 184, 48),
                gauge_track: Color::Rgb(46, 36, 22),

                core_idle_low: Rgb(108, 72, 26),
                core_idle_high: Rgb(164, 112, 34),
                core_mod_low: Rgb(218, 148, 32),
                core_mod_high: Rgb(255, 188, 48),
                core_heavy_low: Rgb(255, 146, 28),
                core_heavy_high: Rgb(255, 232, 142),

                bus_idle: Rgb(62, 42, 24),
                bus_tail: Rgb(198, 108, 42),
                bus_head: Rgb(255, 212, 128),

                alloc_flash: Rgb(255, 248, 210),
                free_ember: Rgb(192, 66, 24),
                vram_free: Rgb(60, 48, 36),
                system_vram: Rgb(126, 112, 96),
                process_palette: AMBER_PALETTE,
            },
            ThemeId::MatrixEmerald => Self {
                bg: Color::Rgb(6, 13, 9),
                panel_bg: Color::Rgb(10, 20, 14),
                border: Color::Rgb(32, 88, 54),
                border_focused: Color::Rgb(86, 255, 148),
                title: Color::Rgb(192, 255, 214),
                text: Color::Rgb(196, 242, 212),
                text_muted: Color::Rgb(92, 146, 112),
                accent: Color::Rgb(78, 255, 144),
                gauge_track: Color::Rgb(20, 44, 28),

                core_idle_low: Rgb(22, 82, 46),
                core_idle_high: Rgb(42, 138, 74),
                core_mod_low: Rgb(48, 188, 92),
                core_mod_high: Rgb(134, 245, 76),
                core_heavy_low: Rgb(188, 255, 68),
                core_heavy_high: Rgb(228, 255, 176),

                bus_idle: Rgb(22, 54, 38),
                bus_tail: Rgb(48, 208, 142),
                bus_head: Rgb(188, 255, 224),

                alloc_flash: Rgb(226, 255, 238),
                free_ember: Rgb(182, 134, 36),
                vram_free: Rgb(34, 56, 44),
                system_vram: Rgb(98, 124, 110),
                process_palette: MATRIX_PALETTE,
            },
        }
    }

    /// Interpolate TrueColor for an inner-core CU hex based on `gpu_busy_percent`,
    /// optional Junction temperature, and radial wave pulse `pulse_delta` (`-0.5..=0.5`).
    pub fn core_color(
        &self,
        gpu_busy_percent: u8,
        junction_temp_c: Option<f32>,
        pulse_delta: f32,
    ) -> Rgb {
        let busy = f32::from(gpu_busy_percent).clamp(0.0, 100.0);

        let base = if busy <= 15.0 {
            self.core_idle_low.lerp(self.core_idle_high, busy / 15.0)
        } else if busy <= 70.0 {
            self.core_mod_low
                .lerp(self.core_mod_high, (busy - 15.0) / 55.0)
        } else {
            self.core_heavy_low
                .lerp(self.core_heavy_high, (busy - 70.0) / 30.0)
        };

        // Subtle thermal shift when junction temperature runs hot (> 68 °C).
        let heated = if let Some(junc) = junction_temp_c {
            let heat = ((junc - 68.0) / 32.0).clamp(0.0, 1.0);
            base.lerp(self.core_heavy_high, heat * 0.32)
        } else {
            base
        };

        heated.modulate(1.0 + pulse_delta)
    }

    /// Deterministic process color mapped by PID (muted slate for System/Kernel).
    pub fn process_color(&self, pid: u32, is_system: bool) -> Rgb {
        if is_system || pid == 0 {
            self.system_vram
        } else {
            self.process_palette[pid_palette_index(pid, self.process_palette.len())]
        }
    }

    /// Semantic temperature color (cool -> warm -> critical).
    pub fn temp_color(&self, temp_c: f32) -> Color {
        if temp_c < 60.0 {
            self.core_idle_high.to_color()
        } else if temp_c < 82.0 {
            self.core_heavy_low.to_color()
        } else {
            self.core_heavy_high.to_color()
        }
    }

    /// Semantic power draw color normalized against optional power cap.
    pub fn power_color(&self, watts: f32, cap_watts: Option<f32>) -> Color {
        let cap = cap_watts.filter(|&c| c > 10.0).unwrap_or(300.0);
        let ratio = (watts / cap).clamp(0.0, 1.3);
        if ratio < 0.35 {
            self.bus_tail.to_color()
        } else if ratio < 0.80 {
            self.core_mod_high
                .lerp(self.core_heavy_low, (ratio - 0.35) / 0.45)
                .to_color()
        } else {
            self.core_heavy_low
                .lerp(
                    self.core_heavy_high,
                    ((ratio - 0.80) / 0.35).clamp(0.0, 1.0),
                )
                .to_color()
        }
    }

    /// Semantic cooling fan color based on duty percentage / RPM.
    pub fn fan_color(&self, fan_percent: Option<u8>, fan_rpm: Option<u32>) -> Color {
        let pct = fan_percent.or_else(|| {
            fan_rpm.map(|r| ((f32::from(r.min(6000) as u16) / 6000.0) * 100.0).round() as u8)
        });
        match pct {
            None | Some(0) => self.text_muted,
            Some(p) if p < 40 => self.bus_tail.to_color(),
            Some(p) if p < 75 => self.core_heavy_low.to_color(),
            Some(_) => self.core_heavy_high.to_color(),
        }
    }
}
