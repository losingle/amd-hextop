//! Zero-overhead Linux CPU, RAM, thermal (`k10temp`/`coretemp`), and RAPL
//! package power collector designed for many-core (32–256+ thread) workstations.
//!
//! Performance discipline:
//! - CPU core/SMT topology, hwmon paths, and RAPL paths are discovered ONCE at startup.
//! - Each tick performs a single `/proc/stat` read (zero per-core sysfs cpufreq polling,
//!   so sleeping C6 cores are never woken and inference latency is never jittered).
//! - `/proc/meminfo` exits early once `MemTotal` and `MemAvailable` are read.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Per-physical-core utilization snapshot (pairing SMT sibling threads).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct CoreLoad {
    /// Primary hardware thread utilization `0.0..=100.0`.
    pub primary_pct: f32,
    /// Optional SMT sibling thread utilization `0.0..=100.0` (matches `primary_pct` if non-SMT).
    pub sibling_pct: Option<f32>,
    /// Maximum load across all threads belonging to this physical core.
    pub peak_pct: f32,
}

/// Immutable host CPU & system RAM telemetry snapshot.
#[derive(Clone, Debug)]
pub struct CpuSnapshot {
    pub model_name: String,
    pub physical_cores: usize,
    pub logical_threads: usize,
    pub total_busy_percent: f32,
    pub sys_percent: f32,
    pub iowait_percent: f32,
    pub core_loads: Vec<CoreLoad>,
    pub temp_c: Option<f32>,
    pub ccd_temps_c: Vec<f32>,
    pub power_watts: Option<f32>,
    pub freq_ghz: Option<f32>,
    pub load_avg: (f32, f32, f32),
    pub mem_total_bytes: u64,
    pub mem_used_bytes: u64,
}

impl CpuSnapshot {
    pub fn mem_used_gib(&self) -> f64 {
        (self.mem_used_bytes as f64) / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn mem_total_gib(&self) -> f64 {
        (self.mem_total_bytes as f64) / (1024.0 * 1024.0 * 1024.0)
    }

    pub fn mem_percent(&self) -> f64 {
        if self.mem_total_bytes == 0 {
            0.0
        } else {
            ((self.mem_used_bytes as f64) / (self.mem_total_bytes as f64) * 100.0).clamp(0.0, 100.0)
        }
    }
}

/// Raw cumulative CPU jiffies parsed from one line of `/proc/stat`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuJiffies {
    pub total: u64,
    pub idle: u64,
    pub system: u64,
    pub iowait: u64,
}

/// Static physical-core -> logical-thread-index mapping discovered once at startup.
#[derive(Clone, Debug)]
struct PhysicalCoreMap {
    threads: Vec<usize>,
}

/// Cached paths for zero-discovery-overhead CPU hwmon temperature reads.
#[derive(Clone, Debug, Default)]
struct CpuThermalPaths {
    package_temp: Option<PathBuf>,
    ccd_temps: Vec<PathBuf>,
}

/// Cached paths for Linux RAPL package energy counter.
#[derive(Clone, Debug)]
struct RaplState {
    energy_path: PathBuf,
    max_range_uj: u64,
    last_energy_uj: Option<u64>,
    last_time: Option<Instant>,
}

/// Stateful lightweight host CPU collector owned by the background collector thread.
pub struct CpuCollector {
    model_name: String,
    cores: Vec<PhysicalCoreMap>,
    logical_threads: usize,
    thermal: CpuThermalPaths,
    rapl: Option<RaplState>,
    freq_path: Option<PathBuf>,
    last_freq_read: Option<Instant>,
    cached_freq_ghz: Option<f32>,
    prev_total: Option<CpuJiffies>,
    prev_threads: Vec<CpuJiffies>,
    stat_buf: String,
}

impl CpuCollector {
    /// Discover static CPU identity, physical core/SMT topology, thermal hwmon,
    /// and RAPL energy path once at startup.
    pub fn discover() -> Self {
        let model_name = read_cpu_model_name();
        let initial_stat = fs::read_to_string("/proc/stat").unwrap_or_default();
        let (total_j, thread_j) = parse_proc_stat(&initial_stat);
        let logical_threads = thread_j.len().max(1);
        let cores = discover_physical_cores(logical_threads);
        let thermal = discover_cpu_thermal_paths();
        let rapl = discover_rapl_package();
        let freq_path = [
            "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq",
            "/sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq",
        ]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file());

        let mut collector = Self {
            model_name,
            cores,
            logical_threads,
            thermal,
            rapl,
            freq_path,
            last_freq_read: None,
            cached_freq_ghz: None,
            prev_total: Some(total_j),
            prev_threads: thread_j,
            stat_buf: String::with_capacity(initial_stat.len().max(4096)),
        };

        // Prime RAPL baseline energy reading if available.
        let _ = collector.sample_rapl_watts();
        collector
    }

    /// Collect one lightweight CPU & RAM telemetry snapshot.
    pub fn collect(&mut self) -> CpuSnapshot {
        // 1. Single read of `/proc/stat` into reusable buffer (no per-line Vec allocation).
        self.stat_buf.clear();
        let read_ok = std::fs::File::open("/proc/stat")
            .and_then(|mut f| std::io::Read::read_to_string(&mut f, &mut self.stat_buf))
            .is_ok();

        let (total_busy, sys_pct, iowait_pct, thread_busy) = if read_ok {
            let (curr_total, curr_threads) = parse_proc_stat(&self.stat_buf);
            let (tb, sp, iow) = self
                .prev_total
                .map(|prev| compute_jiffies_delta(prev, curr_total))
                .unwrap_or((0.0, 0.0, 0.0));

            let mut per_thread = vec![0.0_f32; curr_threads.len()];
            for (idx, &curr) in curr_threads.iter().enumerate() {
                if let Some(&prev) = self.prev_threads.get(idx) {
                    per_thread[idx] = compute_jiffies_delta(prev, curr).0;
                }
            }

            self.prev_total = Some(curr_total);
            self.prev_threads = curr_threads;
            (tb, sp, iow, per_thread)
        } else {
            (0.0, 0.0, 0.0, vec![0.0; self.logical_threads])
        };

        // Map per-thread loads onto physical cores (SMT pairs side-by-side).
        let mut core_loads = Vec::with_capacity(self.cores.len());
        for core in &self.cores {
            let primary_pct = core
                .threads
                .first()
                .and_then(|&t| thread_busy.get(t).copied())
                .unwrap_or(0.0);
            let sibling_pct = if core.threads.len() >= 2 {
                // If SMT > 2 (rare), summarize all non-primary siblings by max load.
                let sib_max = core.threads[1..]
                    .iter()
                    .filter_map(|&t| thread_busy.get(t).copied())
                    .reduce(f32::max)
                    .unwrap_or(0.0);
                Some(sib_max)
            } else {
                None
            };
            let peak_pct = sibling_pct.map_or(primary_pct, |s| primary_pct.max(s));
            core_loads.push(CoreLoad {
                primary_pct,
                sibling_pct,
                peak_pct,
            });
        }

        // 2. Temperatures from cached hwmon paths (2–3 tiny files).
        let temp_c = self
            .thermal
            .package_temp
            .as_deref()
            .and_then(read_millideg_c);
        let ccd_temps_c: Vec<f32> = self
            .thermal
            .ccd_temps
            .iter()
            .filter_map(|p| read_millideg_c(p))
            .collect();

        // 3. RAPL package power (1 file, skipped automatically if EACCES at startup).
        let power_watts = self.sample_rapl_watts();

        // 4. Single-core frequency sampled at most once per second (never wakes idle cores).
        let freq_ghz = self.sample_freq_ghz_throttled();

        // 5. System RAM from first few lines of `/proc/meminfo` + `/proc/loadavg`.
        let (mem_total_bytes, mem_used_bytes) = fs::read_to_string("/proc/meminfo")
            .ok()
            .map(|s| parse_meminfo(&s))
            .unwrap_or((0, 0));
        let load_avg = fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|s| parse_loadavg(&s))
            .unwrap_or((0.0, 0.0, 0.0));

        CpuSnapshot {
            model_name: self.model_name.clone(),
            physical_cores: self.cores.len().max(1),
            logical_threads: self.logical_threads.max(1),
            total_busy_percent: total_busy,
            sys_percent: sys_pct,
            iowait_percent: iowait_pct,
            core_loads,
            temp_c,
            ccd_temps_c,
            power_watts,
            freq_ghz,
            load_avg,
            mem_total_bytes,
            mem_used_bytes,
        }
    }

    fn sample_rapl_watts(&mut self) -> Option<f32> {
        let rapl = self.rapl.as_mut()?;
        let curr_uj = fs::read_to_string(&rapl.energy_path)
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()?;
        let now = Instant::now();

        let watts = match (rapl.last_energy_uj, rapl.last_time) {
            (Some(prev_uj), Some(prev_t)) => {
                let dt = now.saturating_duration_since(prev_t).as_secs_f64();
                compute_rapl_watts(prev_uj, curr_uj, rapl.max_range_uj, dt)
            }
            _ => None,
        };

        rapl.last_energy_uj = Some(curr_uj);
        rapl.last_time = Some(now);
        watts
    }

    fn sample_freq_ghz_throttled(&mut self) -> Option<f32> {
        let path = self.freq_path.as_deref()?;
        let should_read = self
            .last_freq_read
            .map(|t| t.elapsed().as_millis() >= 1000)
            .unwrap_or(true);
        if should_read {
            if let Ok(raw) = fs::read_to_string(path) {
                if let Ok(khz) = raw.trim().parse::<u64>() {
                    self.cached_freq_ghz = Some((khz as f32) / 1_000_000.0);
                }
            }
            self.last_freq_read = Some(Instant::now());
        }
        self.cached_freq_ghz
    }
}

/// Parse aggregate `cpu` and per-thread `cpu<N>` jiffies from `/proc/stat`.
pub fn parse_proc_stat(content: &str) -> (CpuJiffies, Vec<CpuJiffies>) {
    let mut total = CpuJiffies::default();
    let mut threads: Vec<(usize, CpuJiffies)> = Vec::new();

    for line in content.lines() {
        if !line.starts_with("cpu") {
            if !threads.is_empty() {
                // `/proc/stat` groups all `cpu*` lines contiguously at the top.
                break;
            }
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(label) = parts.next() else {
            continue;
        };
        let Some(jiffies) = parse_jiffies_fields(parts) else {
            continue;
        };

        if label == "cpu" {
            total = jiffies;
        } else if let Some(idx_str) = label.strip_prefix("cpu") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                threads.push((idx, jiffies));
            }
        }
    }

    let max_idx = threads
        .iter()
        .map(|(i, _)| *i)
        .max()
        .map(|m| m + 1)
        .unwrap_or(0);
    let mut dense = vec![CpuJiffies::default(); max_idx];
    for (idx, j) in threads {
        dense[idx] = j;
    }

    (total, dense)
}

fn parse_jiffies_fields<'a>(mut parts: impl Iterator<Item = &'a str>) -> Option<CpuJiffies> {
    let user = parts.next()?.parse::<u64>().ok()?;
    let nice = parts.next()?.parse::<u64>().ok()?;
    let system = parts.next()?.parse::<u64>().ok()?;
    let idle = parts.next()?.parse::<u64>().ok()?;
    let iowait = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let irq = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let softirq = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let steal = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    let total = user
        .saturating_add(nice)
        .saturating_add(system)
        .saturating_add(idle)
        .saturating_add(iowait)
        .saturating_add(irq)
        .saturating_add(softirq)
        .saturating_add(steal);

    Some(CpuJiffies {
        total,
        idle: idle.saturating_add(iowait),
        system: system.saturating_add(irq).saturating_add(softirq),
        iowait,
    })
}

/// Compute `(total_busy_pct, sys_pct, iowait_pct)` from two `/proc/stat` samples.
pub fn compute_jiffies_delta(prev: CpuJiffies, curr: CpuJiffies) -> (f32, f32, f32) {
    let dt = curr.total.saturating_sub(prev.total);
    if dt == 0 {
        return (0.0, 0.0, 0.0);
    }
    let d_idle = curr.idle.saturating_sub(prev.idle);
    let d_sys = curr.system.saturating_sub(prev.system);
    let d_iow = curr.iowait.saturating_sub(prev.iowait);
    let busy = dt.saturating_sub(d_idle);

    let total_pct = ((busy as f64) / (dt as f64) * 100.0).clamp(0.0, 100.0) as f32;
    let sys_pct = ((d_sys as f64) / (dt as f64) * 100.0).clamp(0.0, 100.0) as f32;
    let iow_pct = ((d_iow as f64) / (dt as f64) * 100.0).clamp(0.0, 100.0) as f32;
    (total_pct, sys_pct, iow_pct)
}

/// Parse `(mem_total_bytes, mem_used_bytes)` from `/proc/meminfo`, stopping early
/// once `MemTotal` and `MemAvailable` (or `MemFree`) are read.
pub fn parse_meminfo(content: &str) -> (u64, u64) {
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    let mut free_kb: Option<u64> = None;

    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemFree:") {
            free_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        }

        if total_kb.is_some() && avail_kb.is_some() {
            break;
        }
    }

    let total = total_kb.unwrap_or(0).saturating_mul(1024);
    let avail = avail_kb.or(free_kb).unwrap_or(0).saturating_mul(1024);
    let used = total.saturating_sub(avail);
    (total, used)
}

/// Parse 1m / 5m / 15m load averages from `/proc/loadavg`.
pub fn parse_loadavg(content: &str) -> Option<(f32, f32, f32)> {
    let mut parts = content.split_whitespace();
    let l1 = parts.next()?.parse::<f32>().ok()?;
    let l5 = parts.next()?.parse::<f32>().ok()?;
    let l15 = parts.next()?.parse::<f32>().ok()?;
    Some((l1, l5, l15))
}

/// Parse Linux sysfs CPU list syntax (e.g. `"0,16"`, `"0-1"`, `"0-3,64-67"`).
pub fn parse_cpu_list(raw: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in raw.trim().split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.parse::<usize>(), b.parse::<usize>()) {
                for id in start..=end {
                    out.push(id);
                }
            }
        } else if let Ok(id) = p.parse::<usize>() {
            out.push(id);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Compute CPU package power in Watts from two RAPL `energy_uj` readings,
/// cleanly handling hardware counter wraparound via `max_range_uj`.
pub fn compute_rapl_watts(
    prev_uj: u64,
    curr_uj: u64,
    max_range_uj: u64,
    dt_secs: f64,
) -> Option<f32> {
    if dt_secs <= 0.02 || !dt_secs.is_finite() {
        return None;
    }
    let delta_uj = if curr_uj >= prev_uj {
        curr_uj - prev_uj
    } else if max_range_uj > prev_uj {
        (max_range_uj - prev_uj).saturating_add(curr_uj)
    } else {
        return None;
    };
    let watts = (delta_uj as f64) / (dt_secs * 1_000_000.0);
    if watts.is_finite() && (0.0..=2000.0).contains(&watts) {
        Some(watts as f32)
    } else {
        None
    }
}

/// Clean noisy suffixes from `/proc/cpuinfo` model names.
pub fn clean_cpu_model_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for suffix in [
        " 16-Core Processor",
        " 24-Core Processor",
        " 32-Core Processor",
        " 64-Core Processor",
        " 96-Core Processor",
        " 128-Core Processor",
        " Processor",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.trim().to_string();
            break;
        }
    }
    if let Some(idx) = s.find(" w/ ") {
        s.truncate(idx);
    }
    // Strip generic "<N>-Core" suffix if still present (e.g. "AMD EPYC 9654 96-Core").
    if let Some(pos) = s.rfind("-Core") {
        let before = &s[..pos];
        if let Some(space) = before.rfind(' ') {
            if before[space + 1..].bytes().all(|b| b.is_ascii_digit()) {
                s.truncate(space);
            }
        }
    }
    s.trim().to_string()
}

fn read_cpu_model_name() -> String {
    if let Ok(content) = fs::read_to_string("/proc/cpuinfo") {
        for line in content.lines() {
            if let Some((key, val)) = line.split_once(':') {
                if key.trim() == "model name" {
                    let cleaned = clean_cpu_model_name(val);
                    if !cleaned.is_empty() {
                        return cleaned;
                    }
                }
            }
        }
    }
    "Linux Host CPU".to_string()
}

/// Group logical CPUs into physical cores using `topology/thread_siblings_list`
/// (ordered by lowest thread ID per physical core).
fn discover_physical_cores(logical_threads: usize) -> Vec<PhysicalCoreMap> {
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let cpu_root = Path::new("/sys/devices/system/cpu");

    for tid in 0..logical_threads {
        let sib_path = cpu_root
            .join(format!("cpu{tid}"))
            .join("topology/thread_siblings_list");
        let siblings = fs::read_to_string(&sib_path)
            .ok()
            .map(|s| parse_cpu_list(&s))
            .unwrap_or_default();

        if let Some(&leader) = siblings.first() {
            let valid: Vec<usize> = siblings
                .into_iter()
                .filter(|&id| id < logical_threads)
                .collect();
            if !valid.is_empty() {
                groups.entry(leader).or_insert(valid);
                continue;
            }
        }
        groups.entry(tid).or_insert_with(|| vec![tid]);
    }

    groups
        .into_values()
        .map(|threads| PhysicalCoreMap { threads })
        .collect()
}

/// Locate AMD (`k10temp` / `zenpower`) or Intel (`coretemp`) hwmon temperature sensors once.
fn discover_cpu_thermal_paths() -> CpuThermalPaths {
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return CpuThermalPaths::default();
    };

    let mut fallback_pkg: Option<PathBuf> = None;

    for entry in entries.flatten() {
        let hw = entry.path();
        let Ok(name) = fs::read_to_string(hw.join("name")) else {
            continue;
        };
        let drv = name.trim().to_ascii_lowercase();

        if drv == "k10temp" || drv.starts_with("zenpower") || drv == "coretemp" {
            let mut paths = CpuThermalPaths::default();
            for idx in 1..=16 {
                let input = hw.join(format!("temp{idx}_input"));
                if !input.is_file() {
                    continue;
                }
                let label = fs::read_to_string(hw.join(format!("temp{idx}_label")))
                    .ok()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();

                if label == "tctl" || label == "tdie" || label.starts_with("package") {
                    if paths.package_temp.is_none() || label == "tctl" {
                        paths.package_temp = Some(input);
                    }
                } else if label.starts_with("tccd") {
                    paths.ccd_temps.push(input);
                } else if paths.package_temp.is_none() && idx == 1 {
                    paths.package_temp = Some(input);
                }
            }
            if paths.package_temp.is_some() {
                return paths;
            }
        } else if drv == "asusec" || drv == "nct6799" {
            for idx in 1..=8 {
                let input = hw.join(format!("temp{idx}_input"));
                let label = fs::read_to_string(hw.join(format!("temp{idx}_label")))
                    .ok()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                if label.contains("cpu package") || label == "cpu" {
                    fallback_pkg = Some(input);
                    break;
                }
            }
        }
    }

    CpuThermalPaths {
        package_temp: fallback_pkg,
        ccd_temps: Vec::new(),
    }
}

/// Probe readable RAPL package energy counter once (returns `None` cleanly if EACCES).
fn discover_rapl_package() -> Option<RaplState> {
    let base = Path::new("/sys/class/powercap/intel-rapl:0");
    let energy_path = base.join("energy_uj");
    // Verify readability once so we never hit repeated EACCES during polling.
    fs::read_to_string(&energy_path)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    let max_range_uj = fs::read_to_string(base.join("max_energy_range_uj"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(u64::MAX);

    Some(RaplState {
        energy_path,
        max_range_uj,
        last_energy_uj: None,
        last_time: None,
    })
}

fn read_millideg_c(path: &Path) -> Option<f32> {
    let raw = fs::read_to_string(path).ok()?;
    let mdeg = raw.trim().parse::<i64>().ok()?;
    if !(-20_000..=150_000).contains(&mdeg) {
        return None;
    }
    Some((mdeg as f32) / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_proc_stat_handles_128_threads_and_deltas() {
        let mut s1 = String::from("cpu  1000 0 200 8800 100 0 0 0\n");
        let mut s2 = String::from("cpu  1500 0 300 9200 100 0 0 0\n");
        for t in 0..128 {
            s1.push_str(&format!("cpu{t} 100 0 20 880 0 0 0 0\n"));
            let busy_add = if t == 7 { 95 } else { 10 };
            s2.push_str(&format!(
                "cpu{t} {} 0 25 {} 0 0 0 0\n",
                100 + busy_add,
                880 + (100 - busy_add)
            ));
        }

        let (tot1, thr1) = parse_proc_stat(&s1);
        let (tot2, thr2) = parse_proc_stat(&s2);
        assert_eq!(thr1.len(), 128);
        assert_eq!(thr2.len(), 128);

        let (tot_pct, sys_pct, _) = compute_jiffies_delta(tot1, tot2);
        // Delta total = 1000, idle delta = 400 -> busy = 60%
        assert!((tot_pct - 60.0).abs() < 0.2);
        assert!((sys_pct - 10.0).abs() < 0.2);

        let (hot_thread, _, _) = compute_jiffies_delta(thr1[7], thr2[7]);
        assert!(hot_thread > 90.0);
    }

    #[test]
    fn parse_meminfo_and_cpu_list_and_rapl_wrap() {
        let meminfo = "\
MemTotal:       195438368 kB
MemFree:         35407596 kB
MemAvailable:   179180776 kB
Buffers:           490188 kB
";
        let (tot, used) = parse_meminfo(meminfo);
        assert_eq!(tot, 195438368 * 1024);
        assert_eq!(used, (195438368 - 179180776) * 1024);

        assert_eq!(parse_cpu_list("0,16"), vec![0, 16]);
        assert_eq!(parse_cpu_list("0-3,64-65"), vec![0, 1, 2, 3, 64, 65]);

        // Normal RAPL delta: 50 J over 0.5 s = 100 W
        let w = compute_rapl_watts(10_000_000, 60_000_000, 1_000_000_000, 0.5).unwrap();
        assert!((w - 100.0).abs() < 0.1);

        // Counter wraparound: max_range = 100_000_000, prev = 90M, curr = 15M -> delta = 25M uJ / 0.25s = 100W
        let w_wrap = compute_rapl_watts(90_000_000, 15_000_000, 100_000_000, 0.25).unwrap();
        assert!((w_wrap - 100.0).abs() < 0.1);

        assert_eq!(
            clean_cpu_model_name("AMD Ryzen 9 9950X 16-Core Processor"),
            "AMD Ryzen 9 9950X"
        );
        assert_eq!(
            clean_cpu_model_name("AMD Ryzen Threadripper PRO 7985WX 64-Cores"),
            "AMD Ryzen Threadripper PRO 7985WX"
        );
    }
}
