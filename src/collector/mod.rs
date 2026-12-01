//! Background hardware telemetry collector thread (4 Hz / 250 ms) publishing
//! immutable `Arc<SystemSnapshot>` instances to the lock-free-friendly render loop.

pub mod cpu;
#[cfg(target_os = "windows")]
pub mod cpu_win;
pub mod demo;
#[cfg(target_os = "linux")]
pub mod kfd;
#[cfg(target_os = "linux")]
pub mod procfs;
#[cfg(target_os = "linux")]
pub mod sysfs;
#[cfg(target_os = "windows")]
pub mod windows;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpu::CpuSnapshot;
#[cfg(target_os = "linux")]
use cpu::CpuCollector;
#[cfg(target_os = "windows")]
use cpu_win::CpuCollector;
use demo::DemoSimulator;
#[cfg(target_os = "linux")]
use procfs::{collect_processes_for_gpus, finalize_gpu_processes};
#[cfg(target_os = "linux")]
use sysfs::{discover_amd_gpus, read_gpu_telemetry, GpuDeviceInfo};
#[cfg(target_os = "windows")]
use windows::{
    collect_processes_for_gpus, discover_amd_gpus, finalize_gpu_processes, read_gpu_telemetry,
    GpuDeviceInfo,
};

/// Polling period of the collector thread (4 Hz).
pub const COLLECT_INTERVAL: Duration = Duration::from_millis(250);

/// Per-process VRAM consumption entry for a single GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessVram {
    pub pid: u32,
    pub name: String,
    pub vram_bytes: u64,
    pub is_system: bool,
}

/// Complete telemetry & attribution snapshot for one AMD GPU.
#[derive(Clone, Debug)]
pub struct GpuSnapshot {
    pub card_name: String,
    pub pci_slot: String,
    pub model_name: String,
    pub cu_count: u32,
    pub cu_estimated: bool,
    pub vram_total_bytes: u64,
    pub vram_used_bytes: u64,
    pub gpu_busy_percent: Option<u8>,
    pub mem_busy_percent: Option<u8>,
    pub sclk_mhz: Option<u32>,
    pub mclk_mhz: Option<u32>,
    pub power_watts: Option<f32>,
    pub power_cap_watts: Option<f32>,
    pub edge_temp_c: Option<f32>,
    pub junction_temp_c: Option<f32>,
    pub mem_temp_c: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub fan_max_rpm: Option<u32>,
    pub fan_percent: Option<u8>,
    pub processes: Vec<ProcessVram>,
}

impl GpuSnapshot {
    pub fn vram_used_gib(&self) -> f64 {
        (self.vram_used_bytes as f64) / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn vram_total_gib(&self) -> f64 {
        (self.vram_total_bytes as f64) / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn vram_percent(&self) -> f64 {
        if self.vram_total_bytes == 0 {
            0.0
        } else {
            ((self.vram_used_bytes as f64) / (self.vram_total_bytes as f64) * 100.0)
                .clamp(0.0, 100.0)
        }
    }
}

/// Immutable system-wide snapshot shared between collector and renderer.
#[derive(Clone, Debug)]
pub struct SystemSnapshot {
    pub timestamp: Instant,
    pub cpu: CpuSnapshot,
    pub gpus: Vec<GpuSnapshot>,
    pub demo_phase: Option<String>,
}

/// Collector configuration.
#[derive(Clone, Debug)]
pub enum CollectorMode {
    Hardware,
    Demo {
        gpu_count: usize,
        cpu_threads: usize,
    },
}

/// Handle controlling the detached 4 Hz collector thread.
pub struct CollectorHandle {
    shared: Arc<RwLock<Arc<SystemSnapshot>>>,
    stop_flag: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl CollectorHandle {
    /// Collect an initial synchronous snapshot (so frame 0 is populated),
    /// then start the 4 Hz background collector thread.
    pub fn spawn(mode: CollectorMode) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);

        let (initial, runner): (SystemSnapshot, CollectorRunner) = match mode {
            CollectorMode::Demo {
                gpu_count,
                cpu_threads,
            } => {
                let sim = DemoSimulator::new(gpu_count, cpu_threads);
                let first = sim.sample();
                (first, CollectorRunner::Demo(sim))
            }
            CollectorMode::Hardware => {
                let mut hw = HardwareCollector::discover();
                let first = hw.collect();
                (first, CollectorRunner::Hardware(Box::new(hw)))
            }
        };

        let shared = Arc::new(RwLock::new(Arc::new(initial)));
        let shared_clone = Arc::clone(&shared);

        let join_handle = thread::Builder::new()
            .name("amd-hextop-collector".to_string())
            .spawn(move || {
                let mut runner = runner;
                let mut last_discovery = Instant::now();

                while !stop_clone.load(Ordering::Relaxed) {
                    // Sleep in small increments so shutdown responds immediately.
                    let tick_start = Instant::now();
                    while tick_start.elapsed() < COLLECT_INTERVAL {
                        if stop_clone.load(Ordering::Relaxed) {
                            return;
                        }
                        let rem = COLLECT_INTERVAL.saturating_sub(tick_start.elapsed());
                        thread::sleep(rem.min(Duration::from_millis(25)));
                    }

                    if stop_clone.load(Ordering::Relaxed) {
                        return;
                    }

                    // Periodically re-probe hardware if zero GPUs were found initially.
                    if let CollectorRunner::Hardware(ref mut hw) = runner {
                        if hw.devices.is_empty()
                            && last_discovery.elapsed() >= Duration::from_secs(5)
                        {
                            hw.devices = discover_amd_gpus();
                            last_discovery = Instant::now();
                        }
                    }

                    let snap = Arc::new(runner.collect());
                    if let Ok(mut guard) = shared_clone.write() {
                        *guard = snap;
                    }
                }
            })
            .ok();

        Self {
            shared,
            stop_flag,
            join_handle,
        }
    }

    /// Non-blocking snapshot read for the 30 FPS renderer loop.
    #[inline]
    pub fn latest(&self) -> Arc<SystemSnapshot> {
        self.shared
            .read()
            .map(|guard| Arc::clone(&guard))
            .unwrap_or_else(|poisoned| Arc::clone(&poisoned.into_inner()))
    }
}

impl Drop for CollectorHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

struct HardwareCollector {
    devices: Vec<GpuDeviceInfo>,
    cpu: CpuCollector,
    cached_procs: HashMap<String, Vec<ProcessVram>>,
    tick_counter: u64,
}

impl HardwareCollector {
    fn discover() -> Self {
        Self {
            devices: discover_amd_gpus(),
            cpu: CpuCollector::discover(),
            cached_procs: HashMap::new(),
            tick_counter: 0,
        }
    }

    fn collect(&mut self) -> SystemSnapshot {
        let cpu = self.cpu.collect();

        let mut telemetries = Vec::with_capacity(self.devices.len());
        for dev in &self.devices {
            telemetries.push(read_gpu_telemetry(dev));
        }

        // Throttle `/proc/<pid>/fdinfo` directory walk to 1 Hz (every 4th tick)
        // so busy workstations pay near-zero procfs syscall overhead, while live GPU
        // sysfs counters and host `/proc/stat` CPU telemetry stay responsive at 4 Hz.
        let scan_procs = self.tick_counter.is_multiple_of(4) || self.cached_procs.is_empty();
        self.tick_counter = self.tick_counter.wrapping_add(1);

        if scan_procs && !self.devices.is_empty() {
            let gpu_queries: Vec<(&str, u64)> = self
                .devices
                .iter()
                .zip(telemetries.iter())
                .map(|(d, t)| (d.pci_slot.as_str(), t.vram_used_bytes))
                .collect();
            self.cached_procs = collect_processes_for_gpus(&gpu_queries);
        }

        let gpus = self
            .devices
            .iter()
            .zip(telemetries)
            .map(|(dev, tel)| {
                let processes = if scan_procs {
                    self.cached_procs
                        .get(&dev.pci_slot)
                        .cloned()
                        .unwrap_or_default()
                } else {
                    // Refresh synthetic System/Kernel remainder against live `vram_used_bytes`.
                    let user_only: Vec<ProcessVram> = self
                        .cached_procs
                        .get(&dev.pci_slot)
                        .map(|list| list.iter().filter(|p| !p.is_system).cloned().collect())
                        .unwrap_or_default();
                    finalize_gpu_processes(user_only, tel.vram_used_bytes)
                };

                GpuSnapshot {
                    card_name: dev.card_name.clone(),
                    pci_slot: dev.pci_slot.clone(),
                    model_name: dev.model_name.clone(),
                    cu_count: dev.cu_count,
                    cu_estimated: dev.cu_estimated,
                    vram_total_bytes: tel.vram_total_bytes,
                    vram_used_bytes: tel.vram_used_bytes,
                    gpu_busy_percent: tel.gpu_busy_percent,
                    mem_busy_percent: tel.mem_busy_percent,
                    sclk_mhz: tel.sclk_mhz,
                    mclk_mhz: tel.mclk_mhz,
                    power_watts: tel.power_watts,
                    power_cap_watts: tel.power_cap_watts,
                    edge_temp_c: tel.edge_temp_c,
                    junction_temp_c: tel.junction_temp_c,
                    mem_temp_c: tel.mem_temp_c,
                    fan_rpm: tel.fan_rpm,
                    fan_max_rpm: tel.fan_max_rpm,
                    fan_percent: tel.fan_percent,
                    processes,
                }
            })
            .collect();

        SystemSnapshot {
            timestamp: Instant::now(),
            cpu,
            gpus,
            demo_phase: None,
        }
    }
}

enum CollectorRunner {
    Hardware(Box<HardwareCollector>),
    Demo(DemoSimulator),
}

impl CollectorRunner {
    fn collect(&mut self) -> SystemSnapshot {
        match self {
            CollectorRunner::Hardware(hw) => hw.collect(),
            CollectorRunner::Demo(sim) => sim.sample(),
        }
    }
}
