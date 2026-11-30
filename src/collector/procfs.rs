//! Per-process VRAM attribution directly via `/proc/<pid>/fdinfo/*`.
//!
//! Filters for `drm-driver:\tamdgpu`, correlates GPUs via `drm-pdev`,
//! deduplicates shared file descriptors per `(pid, drm-client-id)`, and
//! attributes unallocated kernel/root VRAM (`>= 4 MiB`) as `"System / Kernel / Root"`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use super::ProcessVram;

/// Threshold above which unattributed VRAM is surfaced as `"System / Kernel / Root"`.
pub const SYSTEM_VRAM_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

/// Parsed AMD DRM entry from a single `/proc/<pid>/fdinfo/<fd>` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FdinfoEntry {
    pub drm_pdev: String,
    pub drm_client_id: u64,
    pub vram_bytes: u64,
}

/// Parse a single `/proc/<pid>/fdinfo/<fd>` payload.
///
/// Returns `Some(FdinfoEntry)` only when `drm-driver` is `amdgpu` and
/// both `drm-pdev` and `drm-memory-vram` are present.
pub fn parse_fdinfo_entry(content: &str) -> Option<FdinfoEntry> {
    let mut is_amdgpu = false;
    let mut drm_pdev: Option<String> = None;
    let mut drm_client_id: Option<u64> = None;
    let mut vram_bytes: Option<u64> = None;

    for line in content.lines() {
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();

        match key {
            "drm-driver" => {
                if val == "amdgpu" {
                    is_amdgpu = true;
                } else {
                    return None;
                }
            }
            "drm-pdev" => {
                if !val.is_empty() {
                    drm_pdev = Some(val.to_ascii_lowercase());
                }
            }
            "drm-client-id" => {
                if let Ok(cid) = val.parse::<u64>() {
                    drm_client_id = Some(cid);
                }
            }
            "drm-memory-vram" => {
                vram_bytes = parse_memory_size(val);
            }
            _ => {}
        }
    }

    if !is_amdgpu {
        return None;
    }

    Some(FdinfoEntry {
        drm_pdev: drm_pdev?,
        drm_client_id: drm_client_id.unwrap_or(0),
        vram_bytes: vram_bytes?,
    })
}

/// Parse DRM memory size strings such as `"32909436 KiB"`, `"512 MiB"`,
/// `"2 GiB"`, `"4096 B"`, or bare `"0"` into bytes.
pub fn parse_memory_size(raw: &str) -> Option<u64> {
    let mut parts = raw.split_whitespace();
    let num_str = parts.next()?;
    let unit = parts.next().unwrap_or("B");

    let multiplier: u64 = match unit.to_ascii_lowercase().as_str() {
        "b" | "bytes" => 1,
        "kib" | "kb" | "k" => 1024,
        "mib" | "mb" | "m" => 1024 * 1024,
        "gib" | "gb" | "g" => 1024 * 1024 * 1024,
        "tib" | "tb" | "t" => 1024_u64.pow(4),
        _ => return None,
    };

    if let Ok(int_val) = num_str.parse::<u64>() {
        return Some(int_val.saturating_mul(multiplier));
    }

    if let Ok(float_val) = num_str.parse::<f64>() {
        if float_val.is_finite() && float_val >= 0.0 {
            return Some((float_val * (multiplier as f64)).round() as u64);
        }
    }

    None
}

/// Aggregate raw `(pid, FdinfoEntry)` pairs for a specific GPU PCI slot.
///
/// Deduplicates multiple shared file descriptors per `(pid, drm-client-id)`
/// before summing distinct client allocations belonging to each process.
pub fn aggregate_fdinfo_for_gpu(
    entries: &[(u32, FdinfoEntry)],
    pci_slot: &str,
) -> HashMap<u32, u64> {
    let target = pci_slot.to_ascii_lowercase();
    let mut dedup: HashMap<(u32, u64), u64> = HashMap::new();

    for (pid, entry) in entries {
        if entry.drm_pdev != target {
            continue;
        }
        dedup
            .entry((*pid, entry.drm_client_id))
            .and_modify(|existing| *existing = (*existing).max(entry.vram_bytes))
            .or_insert(entry.vram_bytes);
    }

    let mut per_pid: HashMap<u32, u64> = HashMap::new();
    for ((pid, _client_id), bytes) in dedup {
        if bytes > 0 {
            *per_pid.entry(pid).or_insert(0) = per_pid
                .get(&pid)
                .copied()
                .unwrap_or(0)
                .saturating_add(bytes);
        }
    }
    per_pid
}

/// Scan `/proc/<pid>/fdinfo/*` once across all GPUs, returning raw `(pid, FdinfoEntry)`
/// records. Pre-filters file descriptors via fast `readlink("/proc/<pid>/fd/<fd>")`
/// so only DRM descriptors (`/dev/dri/*`) are opened, keeping CPU overhead minimal.
pub fn scan_proc_amdgpu_fdinfo() -> Vec<(u32, FdinfoEntry)> {
    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };

    let mut collected = Vec::new();

    for proc_entry in proc_entries.flatten() {
        let name = proc_entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };

        let proc_path = proc_entry.path();
        let fd_dir = proc_path.join("fd");
        let fdinfo_dir = proc_path.join("fdinfo");

        let Ok(fds) = fs::read_dir(&fd_dir) else {
            continue;
        };

        for fd_entry in fds.flatten() {
            // Fast symlink filter: amdgpu DRM descriptors point to `/dev/dri/card*` or `/dev/dri/renderD*`.
            let Ok(target) = fs::read_link(fd_entry.path()) else {
                continue;
            };
            let target_str = target.to_string_lossy();
            if !target_str.contains("/dri/") {
                continue;
            }

            let fdinfo_path = fdinfo_dir.join(fd_entry.file_name());
            let Ok(content) = fs::read_to_string(&fdinfo_path) else {
                continue;
            };

            if let Some(entry) = parse_fdinfo_entry(&content) {
                collected.push((pid, entry));
            }
        }
    }

    collected
}

/// Collect per-process VRAM attribution for each requested PCI slot, appending
/// `"System / Kernel / Root"` when unattributed VRAM is `>= 4 MiB` and sorting
/// descending by VRAM usage.
pub fn collect_processes_for_gpus(gpus: &[(&str, u64)]) -> HashMap<String, Vec<ProcessVram>> {
    let raw_entries = scan_proc_amdgpu_fdinfo();
    let mut name_cache: HashMap<u32, String> = HashMap::new();
    let mut result = HashMap::with_capacity(gpus.len());

    for &(pci_slot, vram_used_bytes) in gpus {
        let per_pid = aggregate_fdinfo_for_gpu(&raw_entries, pci_slot);
        let mut procs = Vec::with_capacity(per_pid.len() + 1);

        for (pid, vram_bytes) in per_pid {
            let name = name_cache
                .entry(pid)
                .or_insert_with(|| read_process_name(pid))
                .clone();
            procs.push(ProcessVram {
                pid,
                name,
                vram_bytes,
                is_system: false,
            });
        }

        let finalized = finalize_gpu_processes(procs, vram_used_bytes);
        result.insert(pci_slot.to_string(), finalized);
    }

    result
}

/// Append synthetic `"System / Kernel / Root"` (PID 0) if unattributed VRAM >= 4 MiB
/// and sort descending by VRAM usage (tie-breaking by PID ascending for stability).
pub fn finalize_gpu_processes(
    mut procs: Vec<ProcessVram>,
    vram_used_bytes: u64,
) -> Vec<ProcessVram> {
    procs.retain(|p| p.vram_bytes > 0);
    let attributed_sum: u64 = procs
        .iter()
        .map(|p| p.vram_bytes)
        .fold(0_u64, u64::saturating_add);
    let system_vram = vram_used_bytes.saturating_sub(attributed_sum);

    if system_vram >= SYSTEM_VRAM_THRESHOLD_BYTES {
        procs.push(ProcessVram {
            pid: 0,
            name: "System / Kernel / Root".to_string(),
            vram_bytes: system_vram,
            is_system: true,
        });
    }

    procs.sort_by(|a, b| {
        b.vram_bytes
            .cmp(&a.vram_bytes)
            .then_with(|| a.pid.cmp(&b.pid))
    });

    procs
}

/// Read human-friendly process name from `/proc/<pid>/comm`, falling back
/// to a truncated `/proc/<pid>/cmdline`.
fn read_process_name(pid: u32) -> String {
    let comm_path = Path::new("/proc").join(pid.to_string()).join("comm");
    if let Ok(comm) = fs::read_to_string(&comm_path) {
        let trimmed = comm.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let cmdline_path = Path::new("/proc").join(pid.to_string()).join("cmdline");
    if let Ok(bytes) = fs::read(&cmdline_path) {
        let first_arg = bytes
            .split(|&b| b == 0)
            .next()
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .unwrap_or_default();
        let trimmed = first_arg.trim();
        if !trimmed.is_empty() {
            let basename = trimmed.rsplit('/').next().unwrap_or(trimmed);
            let truncated: String = basename.chars().take(24).collect();
            if !truncated.is_empty() {
                return truncated;
            }
        }
    }

    format!("pid-{pid}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_memory_size_supports_all_units() {
        assert_eq!(parse_memory_size("512 B"), Some(512));
        assert_eq!(parse_memory_size("1024 KiB"), Some(1024 * 1024));
        assert_eq!(parse_memory_size("256 MiB"), Some(256 * 1024 * 1024));
        assert_eq!(parse_memory_size("4 GiB"), Some(4 * 1024 * 1024 * 1024));
        assert_eq!(parse_memory_size("0"), Some(0));
        assert_eq!(parse_memory_size("0 KiB"), Some(0));
        assert_eq!(parse_memory_size("invalid"), None);
    }

    #[test]
    fn parse_fdinfo_and_deduplicate_by_client_id_and_pci_slot() {
        let fd_card1_client1_a = "\
pos:\t0
drm-driver:\tamdgpu
drm-client-id:\t965
drm-pdev:\t0000:03:00.0
drm-memory-vram:\t2 GiB
";
        let fd_card1_client1_b = "\
pos:\t0
drm-driver:\tamdgpu
drm-client-id:\t965
drm-pdev:\t0000:03:00.0
drm-memory-vram:\t2048 MiB
";
        let fd_card1_client2 = "\
drm-driver:\tamdgpu
drm-client-id:\t966
drm-pdev:\t0000:03:00.0
drm-memory-vram:\t524288 KiB
";
        let fd_card2_other_gpu = "\
drm-driver:\tamdgpu
drm-client-id:\t967
drm-pdev:\t0000:07:00.0
drm-memory-vram:\t8 GiB
";
        let fd_non_amd = "\
drm-driver:\ti915
drm-client-id:\t12
drm-pdev:\t0000:00:02.0
drm-memory-vram:\t512 MiB
";

        assert!(parse_fdinfo_entry(fd_non_amd).is_none());

        let entries = vec![
            (1001, parse_fdinfo_entry(fd_card1_client1_a).unwrap()),
            (1001, parse_fdinfo_entry(fd_card1_client1_b).unwrap()),
            (1001, parse_fdinfo_entry(fd_card1_client2).unwrap()),
            (1001, parse_fdinfo_entry(fd_card2_other_gpu).unwrap()),
            (2002, parse_fdinfo_entry(fd_card2_other_gpu).unwrap()),
        ];

        // Card 1: PID 1001 has client 965 (2 GiB, deduplicated across 2 FDs) + client 966 (512 MiB) = 2.5 GiB.
        let card1 = aggregate_fdinfo_for_gpu(&entries, "0000:03:00.0");
        assert_eq!(card1.len(), 1);
        assert_eq!(
            card1.get(&1001).copied(),
            Some(2 * 1024 * 1024 * 1024 + 512 * 1024 * 1024)
        );

        // Card 2: PID 1001 (8 GiB) and PID 2002 (8 GiB), case-insensitive PCI slot.
        let card2 = aggregate_fdinfo_for_gpu(&entries, "0000:07:00.0");
        assert_eq!(card2.get(&1001).copied(), Some(8 * 1024 * 1024 * 1024));
        assert_eq!(card2.get(&2002).copied(), Some(8 * 1024 * 1024 * 1024));
    }

    #[test]
    fn finalize_processes_appends_system_vram_and_sorts_descending() {
        let mib = 1024 * 1024;
        let procs = vec![
            ProcessVram {
                pid: 100,
                name: "small".into(),
                vram_bytes: 512 * mib,
                is_system: false,
            },
            ProcessVram {
                pid: 200,
                name: "large".into(),
                vram_bytes: 4096 * mib,
                is_system: false,
            },
        ];

        // 5000 MiB total used -> 392 MiB unattributed (>= 4 MiB) -> System entry added.
        let res = finalize_gpu_processes(procs.clone(), 5000 * mib);
        assert_eq!(res.len(), 3);
        assert_eq!(res[0].pid, 200);
        assert_eq!(res[1].pid, 100);
        assert_eq!(res[2].pid, 0);
        assert!(res[2].is_system);
        assert_eq!(res[2].name, "System / Kernel / Root");
        assert_eq!(res[2].vram_bytes, 392 * mib);

        // Unattributed < 4 MiB -> no System entry appended.
        let res_no_sys = finalize_gpu_processes(procs, (4096 + 512 + 2) * mib);
        assert_eq!(res_no_sys.len(), 2);
        assert!(res_no_sys.iter().all(|p| !p.is_system));
    }
}
