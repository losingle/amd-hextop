//! CPU and system RAM telemetry for Windows, using only OS-provided data.
//!
//! Mirrors `collector::cpu` on Linux, which reads `/proc/stat`, `/proc/meminfo`
//! and `hwmon`. Windows has no equivalent files, so this module uses:
//!
//!   * `NtQuerySystemInformation(SystemProcessorPerformanceInformation)` for
//!     per-logical-CPU idle/kernel/user time (one call per tick, no PDH),
//!   * `GetLogicalProcessorInformationEx(RelationProcessorCore)` for the
//!     physical-core to SMT-sibling mapping,
//!   * `CallNtPowerInformation(ProcessorInformation)` for the current MHz,
//!   * `GlobalMemoryStatusEx` for physical RAM total and available,
//!   * the registry for the CPU model name.
//!
//! Deliberately left empty because Windows exposes no such measurement:
//! `iowait_percent` (no iowait concept), `load_avg` (no load average),
//! `temp_c`, `ccd_temps_c` and `power_watts` (no OS API for CPU thermal or
//! package power). Nothing here is estimated or synthesised.

use std::ffi::c_void;
use std::ptr;

use super::cpu::{CoreLoad, CpuSnapshot};

const RELATION_PROCESSOR_CORE: u32 = 0;
const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: u32 = 8;
const PROCESSOR_INFORMATION: u32 = 11;
const ERROR_INSUFFICIENT_BUFFER: i32 = 122;

#[repr(C)]
#[derive(Default)]
struct MemoryStatusEx {
    length: u32,
    memory_load: u32,
    total_phys: u64,
    avail_phys: u64,
    total_page_file: u64,
    avail_page_file: u64,
    total_virtual: u64,
    avail_virtual: u64,
    avail_extended_virtual: u64,
}

/// `SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION`: five LARGE_INTEGERs and a ULONG.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPerf {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupt_count: u32,
}

/// `PROCESSOR_POWER_INFORMATION`, one per logical processor.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPower {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

#[repr(C)]
struct ProcessorRelationship {
    flags: u8,
    efficiency_class: u8,
    reserved: [u8; 20],
    group_count: u16,
}

#[repr(C)]
struct GroupAffinity {
    mask: u64,
    group: u16,
    reserved: [u16; 3],
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    fn GetLogicalProcessorInformationEx(
        relationship: u32,
        buffer: *mut u8,
        length: *mut u32,
    ) -> i32;
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(
        class: u32,
        info: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

#[link(name = "powrprof")]
extern "system" {
    fn CallNtPowerInformation(
        level: u32,
        input: *mut c_void,
        input_len: u32,
        output: *mut c_void,
        output_len: u32,
    ) -> i32;
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn cpu_model_name() -> String {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
    };
    let subkey = wide("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0");
    let value = wide("ProcessorNameString");
    let mut buf = [0u16; 256];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return String::from("unknown");
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Physical cores, each with the logical processors that share it.
fn core_topology() -> Vec<Vec<usize>> {
    let mut length: u32 = 0;
    unsafe {
        GetLogicalProcessorInformationEx(
            RELATION_PROCESSOR_CORE,
            ptr::null_mut(),
            &mut length,
        );
    }
    if length == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; length as usize];
    let ok = unsafe {
        GetLogicalProcessorInformationEx(RELATION_PROCESSOR_CORE, buf.as_mut_ptr(), &mut length)
    };
    if ok == 0 {
        return Vec::new();
    }

    let mut cores = Vec::new();
    let mut offset = 0usize;
    while offset + 8 <= buf.len() {
        let relationship = u32::from_ne_bytes(buf[offset..offset + 4].try_into().unwrap());
        let entry_size = u32::from_ne_bytes(buf[offset + 4..offset + 8].try_into().unwrap()) as usize;
        if entry_size < 8 || offset + entry_size > buf.len() {
            break;
        }
        if relationship == RELATION_PROCESSOR_CORE {
            let rel = unsafe { &*(buf.as_ptr().add(offset + 8) as *const ProcessorRelationship) };
            let groups = rel.group_count.max(1) as usize;
            let masks = unsafe {
                std::slice::from_raw_parts(
                    buf.as_ptr().add(offset + 8 + std::mem::size_of::<ProcessorRelationship>())
                        as *const GroupAffinity,
                    groups,
                )
            };
            let mut threads = Vec::new();
            for affinity in masks {
                let mut mask = affinity.mask;
                let mut bit = 0usize;
                while mask != 0 {
                    if mask & 1 != 0 {
                        threads.push(affinity.group as usize * 64 + bit);
                    }
                    mask >>= 1;
                    bit += 1;
                }
            }
            if !threads.is_empty() {
                cores.push(threads);
            }
        }
        offset += entry_size;
    }
    cores
}

fn read_perf() -> Vec<ProcessorPerf> {
    let mut needed: u32 = 0;
    unsafe {
        NtQuerySystemInformation(
            SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
            ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 {
        return Vec::new();
    }
    let count = needed as usize / std::mem::size_of::<ProcessorPerf>();
    let mut buf = vec![ProcessorPerf::default(); count];
    let status = unsafe {
        NtQuerySystemInformation(
            SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
            buf.as_mut_ptr().cast(),
            (count * std::mem::size_of::<ProcessorPerf>()) as u32,
            &mut needed,
        )
    };
    if status < 0 {
        return Vec::new();
    }
    let got = (needed as usize / std::mem::size_of::<ProcessorPerf>()).min(count);
    buf.truncate(got);
    buf
}

fn current_mhz(count: usize) -> Option<f32> {
    if count == 0 {
        return None;
    }
    let mut buf = vec![ProcessorPower::default(); count];
    let status = unsafe {
        CallNtPowerInformation(
            PROCESSOR_INFORMATION,
            ptr::null_mut(),
            0,
            buf.as_mut_ptr().cast(),
            (count * std::mem::size_of::<ProcessorPower>()) as u32,
        )
    };
    if status < 0 {
        return None;
    }
    let sum: u64 = buf.iter().map(|p| u64::from(p.current_mhz)).sum();
    if sum == 0 {
        return None;
    }
    Some(sum as f32 / count as f32 / 1000.0)
}

fn memory() -> (u64, u64) {
    let mut status = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return (0, 0);
    }
    (
        status.total_phys,
        status.total_phys.saturating_sub(status.avail_phys),
    )
}

/// Windows CPU collector: same interface as the Linux one.
pub struct CpuCollector {
    model_name: String,
    cores: Vec<Vec<usize>>,
    prev: Vec<ProcessorPerf>,
}

impl CpuCollector {
    pub fn discover() -> Self {
        let cores = core_topology();
        Self {
            model_name: cpu_model_name(),
            cores,
            prev: read_perf(),
        }
    }

    pub fn collect(&mut self) -> CpuSnapshot {
        let current = read_perf();
        let logical_threads = current.len().max(self.prev.len());

        let mut busy = vec![0.0f32; current.len()];
        let (mut total_delta, mut idle_delta, mut sys_delta) = (0.0f64, 0.0f64, 0.0f64);
        for (index, now) in current.iter().enumerate() {
            let Some(before) = self.prev.get(index) else {
                continue;
            };
            let total = (now.kernel - before.kernel) + (now.user - before.user);
            let idle = now.idle - before.idle;
            if total <= 0 {
                continue;
            }
            let busy_ticks = (total - idle).max(0);
            busy[index] = (busy_ticks as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32;
            total_delta += total as f64;
            idle_delta += idle as f64;
            sys_delta += (now.kernel - before.kernel - idle).max(0) as f64;
        }

        let total_busy_percent = if total_delta > 0.0 {
            ((total_delta - idle_delta) / total_delta * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        let sys_percent = if total_delta > 0.0 {
            (sys_delta / total_delta * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };

        let mut core_loads = Vec::with_capacity(self.cores.len());
        for threads in &self.cores {
            let primary = threads.first().and_then(|&i| busy.get(i)).copied().unwrap_or(0.0);
            let sibling = threads.get(1).and_then(|&i| busy.get(i)).copied();
            let peak = threads
                .iter()
                .filter_map(|&i| busy.get(i))
                .fold(0.0f32, |acc, v| acc.max(*v));
            core_loads.push(CoreLoad {
                primary_pct: primary,
                sibling_pct: sibling,
                peak_pct: peak,
            });
        }
        // Fall back to one row per logical CPU only if the topology was empty.
        if core_loads.is_empty() {
            core_loads = busy
                .iter()
                .map(|&pct| CoreLoad {
                    primary_pct: pct,
                    sibling_pct: None,
                    peak_pct: pct,
                })
                .collect();
        }

        let (mem_total_bytes, mem_used_bytes) = memory();
        let freq_ghz = current_mhz(current.len());

        self.prev = current;

        CpuSnapshot {
            model_name: self.model_name.clone(),
            physical_cores: self.cores.len().max(1),
            logical_threads: logical_threads.max(1),
            total_busy_percent,
            sys_percent,
            // No iowait concept on Windows.
            iowait_percent: 0.0,
            core_loads,
            // No OS API for CPU temperature or package power.
            temp_c: None,
            ccd_temps_c: Vec::new(),
            power_watts: None,
            freq_ghz,
            // No load average on Windows.
            load_avg: (0.0, 0.0, 0.0),
            mem_total_bytes,
            mem_used_bytes,
        }
    }
}
