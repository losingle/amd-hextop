//! Windows telemetry backend: WDDM via PDH counters + the display-driver registry.
//!
//! Linux reads `sysfs`, `procfs` and `kfd`; Windows has none of those. This module
//! fills the same seam the rest of the collector expects
//! (`GpuDeviceInfo`, `GpuTelemetry`, `discover_amd_gpus`, `read_gpu_telemetry`,
//! `collect_processes_for_gpus`, `finalize_gpu_processes`) from:
//!
//!   * adapters, model name and dedicated VRAM: the display class registry key
//!   * per-adapter VRAM in use and per-process attribution: `GPU Adapter Memory`
//!     and `GPU Process Memory` PDH counter sets
//!   * overall GPU busy: the `GPU Engine` counter set, summed over engine types
//!
//! One PDH query is kept for the process lifetime: `GPU Engine` utilisation is a
//! rate counter, so a query opened per tick would always read as "no data yet".
//!
//! Slice-1 limits, on purpose:
//!   * clocks, power, temperatures and fan stay `None` (they need ADLX or HWiNFO)
//!   * the core count comes from a static table and is marked estimated
//!   * with more than one AMD adapter, counters are paired with adapters by order
//!   * `mem_busy_percent` has no direct WDDM analogue and stays `None`

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};
use windows_sys::Win32::System::ProcessStatus::K32GetModuleBaseNameW;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_LOCAL_MACHINE, RRF_RT_REG_QWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

use crate::collector::ProcessVram;

pub mod adlx;

/// Unattributed VRAM below this is not worth a synthetic row (4 MiB).
const SYSTEM_VRAM_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

const DISPLAY_CLASS_KEY: &str =
    "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";

const PATH_ADAPTER_DEDICATED: &str = "\\GPU Adapter Memory(*)\\Dedicated Usage";
const PATH_ADAPTER_SHARED: &str = "\\GPU Adapter Memory(*)\\Shared Usage";
const PATH_ENGINE_UTIL: &str = "\\GPU Engine(*)\\Utilization Percentage";
const PATH_PROC_DEDICATED: &str = "\\GPU Process Memory(*)\\Dedicated Usage";
const PATH_PROC_SHARED: &str = "\\GPU Process Memory(*)\\Shared Usage";

/// Static hardware identity discovered per adapter.
#[derive(Clone, Debug)]
/// `device_dir`/`hwmon_dir` exist only to mirror the Linux struct shape.
#[allow(dead_code)]
pub struct GpuDeviceInfo {
    pub card_index: u32,
    pub card_name: String,
    pub device_dir: PathBuf,
    pub hwmon_dir: Option<PathBuf>,
    /// Holds the PDH adapter instance suffix (`luid_0x..._phys_0`): the
    /// attribution key, playing the role of a PCI slot on Linux.
    pub pci_slot: String,
    pub model_name: String,
    pub cu_count: u32,
    pub cu_estimated: bool,
}

/// Real-time telemetry snapshot for one adapter.
#[derive(Clone, Debug, Default)]
pub struct GpuTelemetry {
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
}

/// One PDH query shared by every read, with its counters added lazily.
struct PdhSession {
    query: PDH_HQUERY,
    counters: HashMap<&'static str, PDH_HCOUNTER>,
}

// The raw handles are owned by this process and only touched under the mutex.
unsafe impl Send for PdhSession {}

static SESSION: OnceLock<Mutex<Option<PdhSession>>> = OnceLock::new();

fn with_session<T>(f: impl FnOnce(&mut PdhSession) -> T) -> Option<T> {
    let cell = SESSION.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().ok()?;
    if guard.is_none() {
        let mut query: PDH_HQUERY = ptr::null_mut();
        if unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        *guard = Some(PdhSession {
            query,
            counters: HashMap::new(),
        });
    }
    guard.as_mut().map(f)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn utf16_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..end]).to_string_lossy().into_owned()
}

fn reg_string(hkey: HKEY, subkey: &str, value: &str) -> Option<String> {
    let (subkey_w, value_w) = (wide(subkey), wide(value));
    let mut buf = vec![0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            hkey,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let text = utf16_to_string(&buf);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn reg_qword(hkey: HKEY, subkey: &str, value: &str) -> Option<u64> {
    let (subkey_w, value_w) = (wide(subkey), wide(value));
    let mut out: u64 = 0;
    let mut size = std::mem::size_of::<u64>() as u32;
    let rc = unsafe {
        RegGetValueW(
            hkey,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_QWORD,
            ptr::null_mut(),
            (&mut out as *mut u64).cast(),
            &mut size,
        )
    };
    if rc == 0 && size as usize == std::mem::size_of::<u64>() {
        Some(out)
    } else {
        None
    }
}

/// Core count by adapter model: Windows has no KFD topology, so this is a table.
fn cores_for_model(model: &str) -> (u32, bool) {
    let m = model.to_ascii_lowercase();
    const TABLE: &[(&str, u32)] = &[
        ("8060s", 40),
        ("8050s", 32),
        ("890m", 16),
        ("880m", 12),
        ("r9700", 64),
        ("9070", 64),
        ("7900", 96),
    ];
    for (needle, cores) in TABLE {
        if m.contains(needle) {
            return (*cores, true);
        }
    }
    (32, true)
}

fn counter_for(session: &mut PdhSession, path: &'static str) -> Option<PDH_HCOUNTER> {
    if let Some(handle) = session.counters.get(path) {
        return Some(*handle);
    }
    let mut counter: PDH_HCOUNTER = ptr::null_mut();
    let path_w = wide(path);
    let rc = unsafe { PdhAddEnglishCounterW(session.query, path_w.as_ptr(), 0, &mut counter) };
    if rc != 0 || counter.is_null() {
        return None;
    }
    session.counters.insert(path, counter);
    Some(counter)
}

/// Read a counter set as `(instance, value)`, refreshing the query once.
fn read_counter_array(session: &mut PdhSession, path: &'static str) -> Vec<(String, f64)> {
    let Some(counter) = counter_for(session, path) else {
        return Vec::new();
    };
    if unsafe { PdhCollectQueryData(session.query) } != 0 {
        return Vec::new();
    }

    let mut size: u32 = 0;
    let mut count: u32 = 0;
    let rc = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut size,
            &mut count,
            ptr::null_mut(),
        )
    };
    if rc != PDH_MORE_DATA && rc != 0 {
        return Vec::new();
    }
    if size == 0 || count == 0 {
        return Vec::new();
    }

    // PDH writes 8-byte-aligned structs; keep the buffer 8-byte aligned.
    let words = (size as usize).div_ceil(8);
    let mut buf = vec![0u64; words];
    let rc = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut size,
            &mut count,
            buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
        )
    };
    if rc != 0 {
        return Vec::new();
    }

    let items = unsafe {
        std::slice::from_raw_parts(
            buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
            count as usize,
        )
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let name = if item.szName.is_null() {
            String::new()
        } else {
            let mut len = 0usize;
            while unsafe { *item.szName.add(len) } != 0 {
                len += 1;
            }
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(item.szName, len) })
        };
        let value = unsafe { item.FmtValue.Anonymous.doubleValue };
        if value.is_finite() {
            out.push((name, value));
        }
    }
    out
}

fn read_path(path: &'static str) -> Vec<(String, f64)> {
    with_session(|s| read_counter_array(s, path)).unwrap_or_default()
}

/// `pid_1234_luid_0x..._phys_0_eng_0_engtype_3D` -> `Some(1234)`
fn instance_pid(instance: &str) -> Option<u32> {
    let rest = instance.strip_prefix("pid_")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Everything from `luid_` onward, used to match an adapter instance.
fn instance_luid_suffix(instance: &str) -> Option<&str> {
    let rest = instance.strip_prefix("pid_")?;
    let pos = rest.find("luid_")?;
    Some(&rest[pos..])
}

fn process_name(pid: u32) -> String {
    if pid == 0 || pid == 4 {
        return "System / Kernel / Root".to_string();
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return format!("pid {pid}");
        }
        let mut buf = [0u16; 260];
        let len = K32GetModuleBaseNameW(handle, ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32);
        CloseHandle(handle);
        if len == 0 {
            format!("pid {pid}")
        } else {
            utf16_to_string(&buf[..len as usize])
        }
    }
}

/// Discover AMD display adapters from the driver class key.
pub fn discover_amd_gpus() -> Vec<GpuDeviceInfo> {
    let adapter_instances: Vec<String> = read_path(PATH_ADAPTER_DEDICATED)
        .into_iter()
        .map(|(name, _)| name)
        .collect();

    let mut devices = Vec::new();
    let mut pdh_idx = 0usize;
    for index in 0..16u32 {
        let subkey = format!("{DISPLAY_CLASS_KEY}\\{index:04}");
        let Some(driver_desc) = reg_string(HKEY_LOCAL_MACHINE, &subkey, "DriverDesc") else {
            continue;
        };
        let provider = reg_string(HKEY_LOCAL_MACHINE, &subkey, "ProviderName").unwrap_or_default();
        let is_amd = provider.to_ascii_lowercase().contains("advanced micro devices")
            || driver_desc.to_ascii_lowercase().contains("radeon");
        if !is_amd {
            continue;
        }

        let pci_slot = adapter_instances
            .get(pdh_idx)
            .cloned()
            .unwrap_or_else(|| format!("phys_{index}"));
        if pdh_idx < adapter_instances.len() {
            pdh_idx += 1;
        }

        let (cu_count, cu_estimated) = cores_for_model(&driver_desc);
        devices.push(GpuDeviceInfo {
            card_index: index,
            card_name: pci_slot.clone(),
            device_dir: PathBuf::new(),
            hwmon_dir: None,
            pci_slot,
            model_name: driver_desc,
            cu_count,
            cu_estimated,
        });
    }
    devices
}

fn adapter_total_bytes(card_index: u32) -> u64 {
    let subkey = format!("{DISPLAY_CLASS_KEY}\\{card_index:04}");
    reg_qword(HKEY_LOCAL_MACHINE, &subkey, "HardwareInformation.qwMemorySize").unwrap_or(0)
}

pub fn read_gpu_telemetry(dev: &GpuDeviceInfo) -> GpuTelemetry {
    let mut used: u64 = 0;
    for path in [PATH_ADAPTER_DEDICATED, PATH_ADAPTER_SHARED] {
        for (instance, value) in read_path(path) {
            if instance.contains(&dev.pci_slot) {
                used = used.saturating_add(value.max(0.0) as u64);
            }
        }
    }

    // A matched instance answers even when the adapter is idle (0 %); no match
    // means the counter set is unavailable, which is different from "idle".
    let busy = {
        let mut total = 0.0f64;
        let mut matched = 0usize;
        for (instance, value) in read_path(PATH_ENGINE_UTIL) {
            if instance.contains(&dev.pci_slot) {
                total += value.max(0.0);
                matched += 1;
            }
        }
        if matched > 0 {
            Some(total.clamp(0.0, 100.0).round() as u8)
        } else {
            None
        }
    };

    let mut tel = GpuTelemetry {
        vram_total_bytes: adapter_total_bytes(dev.card_index),
        vram_used_bytes: used,
        gpu_busy_percent: busy,
        ..Default::default()
    };

    // ADLX is the only Windows source for die temperature, package power,
    // fan speed and clocks. Absent on old OEM drivers, so it stays best-effort.
    if let Some(sample) = pick_adlx_sample(&adlx::sample_all(), dev) {
        tel.edge_temp_c = sample.edge_temp_c;
        tel.junction_temp_c = sample.junction_temp_c;
        tel.power_watts = sample.power_watts.or(sample.board_power_watts);
        tel.sclk_mhz = sample.sclk_mhz;
        tel.mclk_mhz = sample.mclk_mhz;
        tel.fan_rpm = sample.fan_rpm;
        if tel.gpu_busy_percent.is_none() {
            tel.gpu_busy_percent = sample.usage_percent;
        }
    }

    tel
}

/// Pair an ADLX sample with a registry adapter: exact name when there is one,
/// otherwise the only sample when a single AMD adapter is present.
fn pick_adlx_sample<'a>(
    samples: &'a [adlx::AdlxGpuSample],
    dev: &GpuDeviceInfo,
) -> Option<&'a adlx::AdlxGpuSample> {
    if samples.len() == 1 {
        return samples.first();
    }
    let want = dev.model_name.to_ascii_lowercase();
    samples.iter().find(|s| {
        let got = s.name.to_ascii_lowercase();
        !got.is_empty() && (got == want || got.contains(&want) || want.contains(&got))
    })
}

/// Per-process VRAM attribution keyed by the adapter instance suffix.
pub fn collect_processes_for_gpus(gpus: &[(&str, u64)]) -> HashMap<String, Vec<ProcessVram>> {
    let mut result = HashMap::with_capacity(gpus.len());
    if gpus.is_empty() {
        return result;
    }

    let mut per_adapter: HashMap<String, HashMap<u32, u64>> = HashMap::new();
    for path in [PATH_PROC_DEDICATED, PATH_PROC_SHARED] {
        for (instance, value) in read_path(path) {
            let (Some(pid), Some(suffix)) = (instance_pid(&instance), instance_luid_suffix(&instance))
            else {
                continue;
            };
            let Some(adapter) = gpus
                .iter()
                .map(|(slot, _)| *slot)
                .find(|slot| suffix.starts_with(slot))
            else {
                continue;
            };
            let entry = per_adapter
                .entry(adapter.to_string())
                .or_default()
                .entry(pid)
                .or_insert(0);
            *entry = entry.saturating_add(value.max(0.0) as u64);
        }
    }

    let mut name_cache: HashMap<u32, String> = HashMap::new();
    for (slot, used) in gpus {
        let procs: Vec<ProcessVram> = per_adapter
            .remove(*slot)
            .unwrap_or_default()
            .into_iter()
            .map(|(pid, vram_bytes)| ProcessVram {
                pid,
                name: name_cache
                    .entry(pid)
                    .or_insert_with(|| process_name(pid))
                    .clone(),
                vram_bytes,
                is_system: false,
            })
            .collect();
        result.insert(slot.to_string(), finalize_gpu_processes(procs, *used));
    }
    result
}

/// Keep only positive rows, add the unattributed remainder, sort by size.
pub fn finalize_gpu_processes(mut procs: Vec<ProcessVram>, vram_used_bytes: u64) -> Vec<ProcessVram> {
    procs.retain(|p| p.vram_bytes > 0);
    let attributed: u64 = procs
        .iter()
        .map(|p| p.vram_bytes)
        .fold(0u64, u64::saturating_add);
    let remainder = vram_used_bytes.saturating_sub(attributed);
    if remainder >= SYSTEM_VRAM_THRESHOLD_BYTES {
        procs.push(ProcessVram {
            pid: 0,
            name: "System / Kernel / Root".to_string(),
            vram_bytes: remainder,
            is_system: true,
        });
    }
    procs.sort_by(|a, b| b.vram_bytes.cmp(&a.vram_bytes).then_with(|| a.pid.cmp(&b.pid)));
    procs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Operator probe: prints what the Windows backend sees on this machine.
    #[test]
    fn probe_adapters() {
        let gpus = discover_amd_gpus();
        println!("adapters={}", gpus.len());
        for g in &gpus {
            let t = read_gpu_telemetry(g);
            println!(
                "  {} | {} | cu={} est={}",
                g.pci_slot, g.model_name, g.cu_count, g.cu_estimated
            );
            println!(
                "    total={} MiB used={} MiB busy={:?}",
                t.vram_total_bytes / 1_048_576,
                t.vram_used_bytes / 1_048_576,
                t.gpu_busy_percent
            );
            // A rate counter needs a second sample: read once more after a beat.
            std::thread::sleep(std::time::Duration::from_millis(150));
            let t2 = read_gpu_telemetry(g);
            println!("    busy_after_sample={:?}", t2.gpu_busy_percent);
            for (inst, val) in read_path(PATH_ENGINE_UTIL).iter().take(3) { println!("    engine {} = {:.1}", inst, val); }
            let procs = collect_processes_for_gpus(&[(g.pci_slot.as_str(), t2.vram_used_bytes)]);
            if let Some(list) = procs.get(&g.pci_slot) {
                for p in list.iter().take(6) {
                    println!(
                        "    pid={} {} {} MiB system={}",
                        p.pid,
                        p.name,
                        p.vram_bytes / 1_048_576,
                        p.is_system
                    );
                }
            }
        }
    }
}
