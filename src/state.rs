//! Application state, deterministic PID color hashing, animation phase
//! integrators, and outer-shell VRAM allocation delta flash state machine.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::collector::{GpuSnapshot, ProcessVram, SystemSnapshot};
use crate::hex::HoneycombLayout;

/// Maximum number of 4 Hz telemetry history samples retained per GPU (40 seconds).
pub const HISTORY_CAPACITY: usize = 160;

/// Single 4 Hz telemetry point stored in a GPU's rolling history buffer.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TelemetrySample {
    pub power_watts: Option<f32>,
    pub edge_temp_c: Option<f32>,
    pub junction_temp_c: Option<f32>,
}

/// Rolling fixed-capacity ring buffer of 4 Hz temperature & power telemetry.
#[derive(Clone, Debug)]
pub struct TelemetryHistory {
    samples: VecDeque<TelemetrySample>,
    capacity: usize,
}

impl TelemetryHistory {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            samples: VecDeque::with_capacity(cap),
            capacity: cap,
        }
    }

    pub fn push(&mut self, sample: TelemetrySample) {
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    /// Return up to the last `max_points` samples for a specific extractor.
    pub fn recent_series<F>(&self, max_points: usize, extract: F) -> Vec<Option<f32>>
    where
        F: Fn(&TelemetrySample) -> Option<f32>,
    {
        if max_points == 0 {
            return Vec::new();
        }
        let skip = self.samples.len().saturating_sub(max_points);
        self.samples.iter().skip(skip).map(extract).collect()
    }

    /// Peak non-None value across all stored samples for an extractor.
    pub fn peak<F>(&self, extract: F) -> Option<f32>
    where
        F: Fn(&TelemetrySample) -> Option<f32>,
    {
        self.samples.iter().filter_map(extract).reduce(f32::max)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.samples.len()
    }
}

/// 4-frame clockwise circular turbine glyphs for live GPU fan rotation.
const FAN_ROTOR_FRAMES: [char; 4] = ['◴', '◷', '◶', '◵'];

/// Return the animated fan rotor glyph for the current phase and speed.
/// Uses `◌` when fan is stopped (0 RPM) or absent (passive/iGPU).
pub fn fan_rotor_glyph(fan_phase: f64, fan_rpm: Option<u32>, fan_percent: Option<u8>) -> char {
    let spinning =
        fan_rpm.map(|r| r > 0).unwrap_or(false) || fan_percent.map(|p| p > 0).unwrap_or(false);
    if !spinning {
        return '◌';
    }
    let idx =
        (fan_phase.rem_euclid(FAN_ROTOR_FRAMES.len() as f64) as usize) % FAN_ROTOR_FRAMES.len();
    FAN_ROTOR_FRAMES[idx]
}

/// Duration of bright white-cyan flash on newly allocated VRAM hexes.
pub const ALLOC_FLASH_DURATION: Duration = Duration::from_millis(500);

/// Duration of dim ember fade-out on newly freed VRAM hexes.
pub const FREE_EMBER_DURATION: Duration = Duration::from_millis(300);

/// VRAM capacity represented by a single outer-shell hex cell.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Granularity {
    Mib64,
    Mib128,
    Mib256,
}

impl Granularity {
    pub fn from_mib(mib: u32) -> Option<Self> {
        match mib {
            64 => Some(Self::Mib64),
            128 => Some(Self::Mib128),
            256 => Some(Self::Mib256),
            _ => None,
        }
    }

    pub const fn mib(self) -> u32 {
        match self {
            Self::Mib64 => 64,
            Self::Mib128 => 128,
            Self::Mib256 => 256,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mib64 => "64 MiB",
            Self::Mib128 => "128 MiB",
            Self::Mib256 => "256 MiB",
        }
    }

    pub const fn cycle(self) -> Self {
        match self {
            Self::Mib64 => Self::Mib128,
            Self::Mib128 => Self::Mib256,
            Self::Mib256 => Self::Mib64,
        }
    }
}

/// Honeycomb rendering backend.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RenderMode {
    CompactGlyph,
    BrailleCanvas,
}

impl RenderMode {
    pub const fn toggle(self) -> Self {
        match self {
            Self::CompactGlyph => Self::BrailleCanvas,
            Self::BrailleCanvas => Self::CompactGlyph,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::CompactGlyph => "Glyph",
            Self::BrailleCanvas => "Braille",
        }
    }
}

/// Built-in TrueColor themes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ThemeId {
    CyberReactor,
    IndustrialAmber,
    MatrixEmerald,
}

impl ThemeId {
    pub const fn cycle(self) -> Self {
        match self {
            Self::CyberReactor => Self::IndustrialAmber,
            Self::IndustrialAmber => Self::MatrixEmerald,
            Self::MatrixEmerald => Self::CyberReactor,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::CyberReactor => "Cyber Reactor",
            Self::IndustrialAmber => "Industrial Amber",
            Self::MatrixEmerald => "Matrix Emerald",
        }
    }
}

/// Active transient flash animation for an outer-shell VRAM hex cell.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CellFlash {
    None,
    Alloc {
        remaining: Duration,
        total: Duration,
    },
    FreeEmber {
        remaining: Duration,
        total: Duration,
    },
}

impl CellFlash {
    /// Normalized remaining flash strength in `[0.0, 1.0]` (1.0 = just triggered, 0.0 = done).
    pub fn strength(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Alloc { remaining, total } | Self::FreeEmber { remaining, total } => {
                if total.is_zero() {
                    0.0
                } else {
                    (remaining.as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0)
                }
            }
        }
    }

    /// Advance flash timer by `dt`, returning `CellFlash::None` once expired.
    pub fn advance(self, dt: Duration) -> Self {
        match self {
            Self::None => Self::None,
            Self::Alloc { remaining, total } => {
                let next = remaining.saturating_sub(dt);
                if next.is_zero() {
                    Self::None
                } else {
                    Self::Alloc {
                        remaining: next,
                        total,
                    }
                }
            }
            Self::FreeEmber { remaining, total } => {
                let next = remaining.saturating_sub(dt);
                if next.is_zero() {
                    Self::None
                } else {
                    Self::FreeEmber {
                        remaining: next,
                        total,
                    }
                }
            }
        }
    }
}

/// State of a single outer-shell VRAM cell.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OuterCellState {
    pub owner_pid: Option<u32>,
    pub flash: CellFlash,
}

impl Default for OuterCellState {
    fn default() -> Self {
        Self {
            owner_pid: None,
            flash: CellFlash::None,
        }
    }
}

/// State machine tracking VRAM cell ownership changes and allocation/deallocation
/// flash decay timers across frames.
#[derive(Clone, Debug)]
pub struct OuterShellState {
    pub cells: Vec<OuterCellState>,
}

impl OuterShellState {
    /// Create a fresh all-idle outer shell with `cell_count` cells.
    pub fn new(cell_count: usize) -> Self {
        Self {
            cells: vec![OuterCellState::default(); cell_count],
        }
    }

    /// Seed initial owners without triggering startup flash bursts.
    pub fn seed_owners(&mut self, owners: &[Option<u32>]) {
        self.cells = owners
            .iter()
            .map(|&owner_pid| OuterCellState {
                owner_pid,
                flash: CellFlash::None,
            })
            .collect();
    }

    /// Compare incoming cell ownership against previous state and trigger:
    /// - 500 ms `Alloc` flash when a cell transitions `None -> Some(pid)` or changes owner PID
    /// - 300 ms `FreeEmber` fade-out when a cell transitions `Some(pid) -> None`
    pub fn apply_owners(&mut self, new_owners: &[Option<u32>]) {
        if self.cells.len() != new_owners.len() {
            self.seed_owners(new_owners);
            return;
        }

        for (cell, &next_owner) in self.cells.iter_mut().zip(new_owners.iter()) {
            match (cell.owner_pid, next_owner) {
                (None, Some(pid)) => {
                    cell.owner_pid = Some(pid);
                    cell.flash = CellFlash::Alloc {
                        remaining: ALLOC_FLASH_DURATION,
                        total: ALLOC_FLASH_DURATION,
                    };
                }
                (Some(old_pid), Some(new_pid)) if old_pid != new_pid => {
                    cell.owner_pid = Some(new_pid);
                    cell.flash = CellFlash::Alloc {
                        remaining: ALLOC_FLASH_DURATION,
                        total: ALLOC_FLASH_DURATION,
                    };
                }
                (Some(_), None) => {
                    cell.owner_pid = None;
                    cell.flash = CellFlash::FreeEmber {
                        remaining: FREE_EMBER_DURATION,
                        total: FREE_EMBER_DURATION,
                    };
                }
                _ => {}
            }
        }
    }

    /// Advance all active flash decay timers by `dt`.
    pub fn tick(&mut self, dt: Duration) {
        for cell in &mut self.cells {
            if cell.flash != CellFlash::None {
                cell.flash = cell.flash.advance(dt);
            }
        }
    }
}

/// Per-GPU animation & cached honeycomb geometry state.
#[derive(Clone, Debug)]
pub struct GpuVisualState {
    pub layout: HoneycombLayout,
    pub shell: OuterShellState,
    pub process_hex_counts: Vec<usize>,
    pub core_phase: f64,
    pub bus_phase: f64,
    pub fan_phase: f64,
    pub history: TelemetryHistory,
    last_snapshot_ts: Option<Instant>,
    granularity: Granularity,
}

impl GpuVisualState {
    fn from_snapshot(gpu: &GpuSnapshot, granularity: Granularity) -> Self {
        let target_cells = target_vram_cell_count(gpu.vram_total_bytes, granularity.mib());
        let layout = HoneycombLayout::build(gpu.cu_count, target_cells);
        let (owners, hex_counts) = compute_vram_cell_assignments(
            gpu.vram_total_bytes,
            layout.vram_cell_count,
            &gpu.processes,
        );
        let mut shell = OuterShellState::new(layout.vram_cell_count);
        shell.seed_owners(&owners);

        Self {
            layout,
            shell,
            process_hex_counts: hex_counts,
            core_phase: 0.0,
            bus_phase: 0.0,
            fan_phase: 0.0,
            history: TelemetryHistory::new(HISTORY_CAPACITY),
            last_snapshot_ts: None,
            granularity,
        }
    }

    fn sync_snapshot(&mut self, gpu: &GpuSnapshot, snapshot_ts: Instant, granularity: Granularity) {
        let granularity_changed = self.granularity != granularity;
        let snapshot_changed = self.last_snapshot_ts != Some(snapshot_ts);

        if !granularity_changed && !snapshot_changed {
            return;
        }

        if snapshot_changed {
            self.history.push(TelemetrySample {
                power_watts: gpu.power_watts,
                edge_temp_c: gpu.edge_temp_c,
                junction_temp_c: gpu.junction_temp_c,
            });
        }

        let target_cells = target_vram_cell_count(gpu.vram_total_bytes, granularity.mib());
        if self.layout.cu_count != gpu.cu_count || self.layout.target_vram_cells != target_cells {
            self.layout = HoneycombLayout::build(gpu.cu_count, target_cells);
        }

        let (owners, hex_counts) = compute_vram_cell_assignments(
            gpu.vram_total_bytes,
            self.layout.vram_cell_count,
            &gpu.processes,
        );

        if granularity_changed {
            self.shell.seed_owners(&owners);
            self.granularity = granularity;
        } else {
            self.shell.apply_owners(&owners);
        }

        self.process_hex_counts = hex_counts;
        self.last_snapshot_ts = Some(snapshot_ts);
    }

    /// Actual MiB represented by one outer-shell hex cell after snapping to
    /// a closed D6-symmetric hexagonal shell.
    pub fn effective_mib_per_cell(&self, vram_total_bytes: u64) -> f64 {
        let total_mib = (vram_total_bytes as f64) / (1024.0 * 1024.0);
        total_mib / (self.layout.vram_cell_count.max(1) as f64)
    }

    fn advance_animation(&mut self, gpu: &GpuSnapshot, dt: Duration) {
        let dt_s = dt.as_secs_f64();

        // Outward radial pulse speed scales with GFX load and power draw.
        let gfx = f64::from(gpu.gpu_busy_percent.unwrap_or(0)) / 100.0;
        let power_factor = gpu
            .power_watts
            .map(|w| ((f64::from(w) - 30.0) / 350.0).clamp(0.0, 1.0))
            .unwrap_or(gfx);
        let core_speed = 1.3 + 4.4 * gfx + 1.4 * power_factor;
        self.core_phase = (self.core_phase + dt_s * core_speed) % (std::f64::consts::TAU * 1000.0);

        // UMC bus rotational speed scales directly with memory controller busy %.
        let mem = f64::from(gpu.mem_busy_percent.unwrap_or(0)) / 100.0;
        let bus_len = self.layout.bus_cells.len().max(1) as f64;
        // Cells traversed per second: slow idle drift -> rapid high-bandwidth orbit.
        let cells_per_sec = 2.0 + 30.0 * mem;
        self.bus_phase = (self.bus_phase + dt_s * cells_per_sec) % bus_len;

        // Fan turbine rotor speed scales proportionally with real RPM / duty %.
        let fan_norm = match (gpu.fan_rpm, gpu.fan_max_rpm, gpu.fan_percent) {
            (Some(0), _, _) => 0.0,
            (Some(rpm), Some(max_rpm), _) if max_rpm > 0 => {
                (f64::from(rpm) / f64::from(max_rpm)).clamp(0.08, 1.0)
            }
            (Some(rpm), _, _) => (f64::from(rpm) / 4500.0).clamp(0.08, 1.0),
            (_, _, Some(pct)) if pct > 0 => (f64::from(pct) / 100.0).clamp(0.08, 1.0),
            _ => 0.0,
        };
        if fan_norm > 0.0 {
            // 2.5 frames/sec at low idle RPM up to ~20 frames/sec at full blast.
            let rotor_fps = 2.0 + 18.0 * fan_norm;
            self.fan_phase = (self.fan_phase + dt_s * rotor_fps) % (FAN_ROTOR_FRAMES.len() as f64);
        }

        self.shell.tick(dt);
    }
}

/// Single 4 Hz host CPU telemetry point stored in rolling history.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CpuHistorySample {
    pub load_pct: f32,
    pub temp_c: Option<f32>,
    pub power_watts: Option<f32>,
}

/// Rolling fixed-capacity ring buffer of host CPU load, temperature, and power.
#[derive(Clone, Debug)]
pub struct CpuHistory {
    samples: VecDeque<CpuHistorySample>,
    capacity: usize,
}

impl CpuHistory {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            samples: VecDeque::with_capacity(cap),
            capacity: cap,
        }
    }

    pub fn push(&mut self, sample: CpuHistorySample) {
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn recent_series<F>(&self, max_points: usize, extract: F) -> Vec<Option<f32>>
    where
        F: Fn(&CpuHistorySample) -> Option<f32>,
    {
        if max_points == 0 {
            return Vec::new();
        }
        let skip = self.samples.len().saturating_sub(max_points);
        self.samples.iter().skip(skip).map(extract).collect()
    }

    pub fn peak<F>(&self, extract: F) -> Option<f32>
    where
        F: Fn(&CpuHistorySample) -> Option<f32>,
    {
        self.samples.iter().filter_map(extract).reduce(f32::max)
    }
}

/// Top-level application state owned exclusively by the render/event thread.
pub struct AppState {
    pub granularity: Granularity,
    pub render_mode: RenderMode,
    pub theme: ThemeId,
    pub active_gpu: usize,
    /// When `true` on multi-GPU hosts, zoom into `active_gpu` full-screen;
    /// by default (`false`) all GPUs (up to 4) render simultaneously on one screen.
    pub single_focus: bool,
    /// Toggle top Workstation CPU & RAM Command Deck (`c` key).
    pub show_cpu: bool,
    pub paused: bool,
    pub process_scroll: usize,
    pub should_quit: bool,
    pub cpu_history: CpuHistory,
    last_cpu_ts: Option<Instant>,
    pub gpu_visuals: HashMap<String, GpuVisualState>,
}

impl AppState {
    pub fn new(granularity: Granularity) -> Self {
        Self {
            granularity,
            render_mode: RenderMode::CompactGlyph,
            theme: ThemeId::CyberReactor,
            active_gpu: 0,
            single_focus: false,
            show_cpu: true,
            paused: false,
            process_scroll: 0,
            should_quit: false,
            cpu_history: CpuHistory::new(HISTORY_CAPACITY),
            last_cpu_ts: None,
            gpu_visuals: HashMap::new(),
        }
    }

    /// Synchronize visual states with the latest immutable `SystemSnapshot`
    /// and advance smooth animations by `dt`.
    pub fn update(&mut self, snapshot: &SystemSnapshot, dt: Duration) {
        if self.last_cpu_ts != Some(snapshot.timestamp) {
            self.cpu_history.push(CpuHistorySample {
                load_pct: snapshot.cpu.total_busy_percent,
                temp_c: snapshot.cpu.temp_c,
                power_watts: snapshot.cpu.power_watts,
            });
            self.last_cpu_ts = Some(snapshot.timestamp);
        }

        if !snapshot.gpus.is_empty() && self.active_gpu >= snapshot.gpus.len() {
            self.active_gpu = 0;
        }
        if snapshot.gpus.len() < 2 {
            self.single_focus = false;
        }

        for gpu in &snapshot.gpus {
            let entry = self
                .gpu_visuals
                .entry(gpu.pci_slot.clone())
                .or_insert_with(|| GpuVisualState::from_snapshot(gpu, self.granularity));
            entry.sync_snapshot(gpu, snapshot.timestamp, self.granularity);
            if !self.paused {
                entry.advance_animation(gpu, dt);
            }
        }
    }

    pub fn toggle_cpu_panel(&mut self) {
        self.show_cpu = !self.show_cpu;
    }

    pub fn cycle_granularity(&mut self) {
        self.granularity = self.granularity.cycle();
    }

    pub fn toggle_render_mode(&mut self) {
        self.render_mode = self.render_mode.toggle();
    }

    pub fn cycle_theme(&mut self) {
        self.theme = self.theme.cycle();
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
    }

    pub fn next_gpu(&mut self, gpu_count: usize) {
        if gpu_count > 1 {
            self.active_gpu = (self.active_gpu + 1) % gpu_count;
            self.process_scroll = 0;
        }
    }

    pub fn toggle_single_focus(&mut self, gpu_count: usize) {
        if gpu_count >= 2 {
            self.single_focus = !self.single_focus;
        }
    }

    pub fn scroll_processes_down(&mut self, max_items: usize) {
        if max_items > 1 && self.process_scroll + 1 < max_items {
            self.process_scroll += 1;
        }
    }

    pub fn scroll_processes_up(&mut self) {
        self.process_scroll = self.process_scroll.saturating_sub(1);
    }
}

/// Target VRAM cell count before snapping to the nearest complete closed hex shell.
pub fn target_vram_cell_count(vram_total_bytes: u64, granularity_mib: u32) -> usize {
    let gran = f64::from(granularity_mib.max(1));
    let total_mib = (vram_total_bytes as f64) / (1024.0 * 1024.0);
    (total_mib / gran).round().max(1.0) as usize
}

/// Proportionally map sorted process VRAM consumption onto `total_cells` closed
/// outer-shell hexes so 100% VRAM usage cleanly fills every cell of the hexagon.
pub fn compute_vram_cell_assignments(
    vram_total_bytes: u64,
    total_cells: usize,
    processes: &[ProcessVram],
) -> (Vec<Option<u32>>, Vec<usize>) {
    let total_cells = total_cells.max(1);
    let cell_bytes = ((vram_total_bytes as f64) / (total_cells as f64)).max(1.0);

    let mut owners = vec![None; total_cells];
    let mut hex_counts = Vec::with_capacity(processes.len());
    let mut cursor = 0_usize;

    for proc in processes {
        let remaining = total_cells.saturating_sub(cursor);
        if remaining == 0 {
            hex_counts.push(0);
            continue;
        }

        let rounded = ((proc.vram_bytes as f64) / cell_bytes).round() as usize;
        let count = rounded.min(remaining);
        for slot in &mut owners[cursor..cursor + count] {
            *slot = Some(proc.pid);
        }
        cursor += count;
        hex_counts.push(count);
    }

    (owners, hex_counts)
}

/// Deterministic, order-independent palette index for a process PID using
/// a SplitMix64 avalanche mix so colors never shuffle when rankings change.
pub fn pid_palette_index(pid: u32, palette_len: usize) -> usize {
    if palette_len == 0 {
        return 0;
    }
    let mut z = u64::from(pid).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z as usize) % palette_len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_delta_flash_full_lifecycle_alloc_decay_free_ember_idle() {
        let mut shell = OuterShellState::new(3);
        assert_eq!(shell.cells[0].owner_pid, None);
        assert_eq!(shell.cells[0].flash, CellFlash::None);

        // 1. Allocate cell 0 & 1 -> triggers 500 ms Alloc flash.
        shell.apply_owners(&[Some(42100), Some(42100), None]);
        assert_eq!(shell.cells[0].owner_pid, Some(42100));
        assert_eq!(
            shell.cells[0].flash,
            CellFlash::Alloc {
                remaining: ALLOC_FLASH_DURATION,
                total: ALLOC_FLASH_DURATION,
            }
        );
        assert_eq!(shell.cells[2].flash, CellFlash::None);

        // 2. Partial decay (250 ms) -> half strength; re-applying same owner preserves decay.
        shell.tick(Duration::from_millis(250));
        assert!((shell.cells[0].flash.strength() - 0.5).abs() < 0.01);
        shell.apply_owners(&[Some(42100), Some(42100), None]);
        assert!((shell.cells[0].flash.strength() - 0.5).abs() < 0.01);

        // 3. Remaining 250 ms -> flash settles to None while ownership stays active.
        shell.tick(Duration::from_millis(250));
        assert_eq!(shell.cells[0].owner_pid, Some(42100));
        assert_eq!(shell.cells[0].flash, CellFlash::None);

        // 4. Free cell 0 & reassign cell 1 -> cell 0 enters 300 ms FreeEmber, cell 1 enters 500 ms Alloc.
        shell.apply_owners(&[None, Some(99001), None]);
        assert_eq!(shell.cells[0].owner_pid, None);
        assert_eq!(
            shell.cells[0].flash,
            CellFlash::FreeEmber {
                remaining: FREE_EMBER_DURATION,
                total: FREE_EMBER_DURATION,
            }
        );
        assert_eq!(shell.cells[1].owner_pid, Some(99001));
        assert_eq!(
            shell.cells[1].flash,
            CellFlash::Alloc {
                remaining: ALLOC_FLASH_DURATION,
                total: ALLOC_FLASH_DURATION,
            }
        );

        // 5. Ember decay -> half at 150 ms -> idle at 300 ms.
        shell.tick(Duration::from_millis(150));
        assert!((shell.cells[0].flash.strength() - 0.5).abs() < 0.01);
        shell.tick(Duration::from_millis(150));
        assert_eq!(shell.cells[0].flash, CellFlash::None);
        assert_eq!(shell.cells[0].owner_pid, None);
    }

    #[test]
    fn pid_palette_index_is_deterministic_and_bounded() {
        let len = 14;
        let idx_a = pid_palette_index(42100, len);
        let idx_b = pid_palette_index(42100, len);
        assert_eq!(idx_a, idx_b);
        assert!(idx_a < len);
        assert_eq!(pid_palette_index(123, 0), 0);
    }

    #[test]
    fn telemetry_history_evicts_oldest_and_tracks_peak() {
        let mut hist = TelemetryHistory::new(3);
        for (p, t) in [(100.0, 50.0), (250.0, 75.0), (410.0, 94.0), (180.0, 62.0)] {
            hist.push(TelemetrySample {
                power_watts: Some(p),
                edge_temp_c: Some(t - 15.0),
                junction_temp_c: Some(t),
            });
        }
        assert_eq!(hist.len(), 3);
        let recent_pwr = hist.recent_series(10, |s| s.power_watts);
        assert_eq!(recent_pwr, vec![Some(250.0), Some(410.0), Some(180.0)]);
        assert_eq!(hist.peak(|s| s.power_watts), Some(410.0));
        assert_eq!(hist.peak(|s| s.junction_temp_c), Some(94.0));
    }

    #[test]
    fn fan_rotor_glyph_stops_at_zero_and_rotates_clockwise() {
        assert_eq!(fan_rotor_glyph(1.5, Some(0), Some(0)), '◌');
        assert_eq!(fan_rotor_glyph(1.5, None, None), '◌');
        assert_eq!(fan_rotor_glyph(0.1, Some(890), Some(15)), '◴');
        assert_eq!(fan_rotor_glyph(1.1, Some(890), Some(15)), '◷');
        assert_eq!(fan_rotor_glyph(2.1, Some(890), Some(15)), '◶');
        assert_eq!(fan_rotor_glyph(3.1, Some(890), Some(15)), '◵');
    }
}
