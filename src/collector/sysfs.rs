//! Direct Linux `sysfs` DRM & hwmon reader for AMD GPUs (`0x1002`).
//! Performs zero external subprocess calls.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::kfd::{load_kfd_nodes, resolve_cu_count};

/// Static hardware identity discovered per AMD DRM card.
#[derive(Clone, Debug)]
pub struct GpuDeviceInfo {
    pub card_index: u32,
    pub card_name: String,
    pub device_dir: PathBuf,
    pub hwmon_dir: Option<PathBuf>,
    pub pci_slot: String,
    pub model_name: String,
    pub cu_count: u32,
    pub cu_estimated: bool,
}

/// Real-time hardware telemetry snapshot for one GPU.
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

/// Discover all AMD GPUs (`vendor == 0x1002`) under `/sys/class/drm/card[0-9]*`
/// that expose `mem_info_vram_total`, correlated with KFD topology for CU counts.
pub fn discover_amd_gpus() -> Vec<GpuDeviceInfo> {
    let kfd_nodes = load_kfd_nodes();
    let drm_root = Path::new("/sys/class/drm");
    let Ok(entries) = fs::read_dir(drm_root) else {
        return Vec::new();
    };

    let mut devices = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(index_str) = name.strip_prefix("card") else {
            continue;
        };
        if index_str.is_empty() || !index_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(card_index) = index_str.parse::<u32>() else {
            continue;
        };

        let device_dir = entry.path().join("device");
        let Ok(vendor) = fs::read_to_string(device_dir.join("vendor")) else {
            continue;
        };
        if !vendor.trim().eq_ignore_ascii_case("0x1002") {
            continue;
        }

        // Must expose mem_info_vram_total with a valid non-zero byte capacity.
        let Some(vram_total) = read_u64_file(&device_dir.join("mem_info_vram_total")) else {
            continue;
        };
        if vram_total == 0 {
            continue;
        }

        let uevent = fs::read_to_string(device_dir.join("uevent")).unwrap_or_default();
        let pci_slot = parse_uevent_field(&uevent, "PCI_SLOT_NAME")
            .unwrap_or_else(|| format!("unknown-{}", name));
        let pci_device_id = parse_uevent_field(&uevent, "PCI_ID")
            .and_then(|id| parse_pci_id_device(&id))
            .or_else(|| {
                fs::read_to_string(device_dir.join("device"))
                    .ok()
                    .and_then(|s| parse_hex_u32(s.trim()))
            });

        let render_minor = find_render_minor(&device_dir.join("drm"));
        let (cu_count, cu_estimated) = resolve_cu_count(&kfd_nodes, render_minor, pci_device_id);
        let hwmon_dir = find_hwmon_dir(&device_dir.join("hwmon"));
        let model_name = resolve_model_name(&device_dir, pci_device_id);

        devices.push(GpuDeviceInfo {
            card_index,
            card_name: name,
            device_dir,
            hwmon_dir,
            pci_slot,
            model_name,
            cu_count,
            cu_estimated,
        });
    }

    devices.sort_by_key(|d| d.card_index);
    devices
}

/// Read live telemetry metrics for a discovered GPU directly from sysfs.
pub fn read_gpu_telemetry(dev: &GpuDeviceInfo) -> GpuTelemetry {
    let dir = &dev.device_dir;

    let vram_total_bytes = read_u64_file(&dir.join("mem_info_vram_total")).unwrap_or(0);
    let vram_used_bytes = read_u64_file(&dir.join("mem_info_vram_used")).unwrap_or(0);

    let gpu_busy_percent = read_u64_file(&dir.join("gpu_busy_percent")).map(|v| v.min(100) as u8);
    let mem_busy_percent = read_u64_file(&dir.join("mem_busy_percent")).map(|v| v.min(100) as u8);

    let sclk_mhz = fs::read_to_string(dir.join("pp_dpm_sclk"))
        .ok()
        .and_then(|s| parse_dpm_active_mhz(&s));
    let mclk_mhz = fs::read_to_string(dir.join("pp_dpm_mclk"))
        .ok()
        .and_then(|s| parse_dpm_active_mhz(&s));

    let hwmon = dev
        .hwmon_dir
        .clone()
        .or_else(|| find_hwmon_dir(&dir.join("hwmon")));

    let (
        power_watts,
        power_cap_watts,
        edge_temp_c,
        junction_temp_c,
        mem_temp_c,
        fan_rpm,
        fan_max_rpm,
        fan_percent,
    ) = if let Some(hw) = hwmon {
        let power_uw = read_u64_file(&hw.join("power1_average"))
            .or_else(|| read_u64_file(&hw.join("power1_input")));
        let power_w = power_uw.map(|uw| (uw as f32) / 1_000_000.0);
        let power_cap_w = read_u64_file(&hw.join("power1_cap")).map(|uw| (uw as f32) / 1_000_000.0);

        let (edge, junction, mem) = read_hwmon_temps(&hw);
        let (rpm, max_rpm, pct) = read_hwmon_fan(&hw);
        (power_w, power_cap_w, edge, junction, mem, rpm, max_rpm, pct)
    } else {
        (None, None, None, None, None, None, None, None)
    };

    GpuTelemetry {
        vram_total_bytes,
        vram_used_bytes,
        gpu_busy_percent,
        mem_busy_percent,
        sclk_mhz,
        mclk_mhz,
        power_watts,
        power_cap_watts,
        edge_temp_c,
        junction_temp_c,
        mem_temp_c,
        fan_rpm,
        fan_max_rpm,
        fan_percent,
    }
}

/// Read Edge, Junction/Hotspot, and Memory temperatures in Celsius from hwmon.
fn read_hwmon_temps(hwmon_dir: &Path) -> (Option<f32>, Option<f32>, Option<f32>) {
    let mut edge: Option<f32> = None;
    let mut junction: Option<f32> = None;
    let mut mem: Option<f32> = None;

    // Inspect temp1..=temp4 labels first for maximum accuracy across kernel versions.
    for idx in 1..=4 {
        let input_path = hwmon_dir.join(format!("temp{idx}_input"));
        let Some(millideg) = read_i64_file(&input_path) else {
            continue;
        };
        let celsius = (millideg as f32) / 1000.0;
        let label = fs::read_to_string(hwmon_dir.join(format!("temp{idx}_label")))
            .ok()
            .map(|s| s.trim().to_ascii_lowercase());

        match label.as_deref() {
            Some("edge") => edge = Some(celsius),
            Some("junction") | Some("hotspot") => junction = Some(celsius),
            Some("mem") | Some("memory") | Some("vram") => mem = Some(celsius),
            None if idx == 1 && edge.is_none() => edge = Some(celsius),
            None if idx == 2 && junction.is_none() => junction = Some(celsius),
            None if idx == 3 && mem.is_none() => mem = Some(celsius),
            _ => {}
        }
    }

    // Fallback to standard hwmon channel numbers if labels were non-standard.
    if edge.is_none() {
        edge = read_i64_file(&hwmon_dir.join("temp1_input")).map(|m| (m as f32) / 1000.0);
    }
    if junction.is_none() {
        junction = read_i64_file(&hwmon_dir.join("temp2_input")).map(|m| (m as f32) / 1000.0);
    }

    (edge, junction, mem)
}

/// Read GPU fan speed (RPM), max RPM, and duty percentage from hwmon.
fn read_hwmon_fan(hwmon_dir: &Path) -> (Option<u32>, Option<u32>, Option<u8>) {
    let rpm =
        read_u64_file(&hwmon_dir.join("fan1_input")).map(|v| v.min(u64::from(u32::MAX)) as u32);
    let max_rpm =
        read_u64_file(&hwmon_dir.join("fan1_max")).map(|v| v.min(u64::from(u32::MAX)) as u32);
    let pwm = read_u64_file(&hwmon_dir.join("pwm1"));
    let pwm_max = read_u64_file(&hwmon_dir.join("pwm1_max"));

    let pct = compute_fan_percent(pwm, pwm_max, rpm, max_rpm);
    (rpm, max_rpm, pct)
}

/// Compute fan duty cycle percentage from PWM (`pwm1 / pwm1_max`) with fallback
/// to `fan1_input / fan1_max`.
pub fn compute_fan_percent(
    pwm: Option<u64>,
    pwm_max: Option<u64>,
    rpm: Option<u32>,
    max_rpm: Option<u32>,
) -> Option<u8> {
    if let Some(p) = pwm {
        let denom = pwm_max.filter(|&m| m > 0).unwrap_or(255);
        let pct = ((p as f64) / (denom as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8;
        return Some(pct);
    }
    if let (Some(r), Some(max_r)) = (rpm, max_rpm) {
        if max_r > 0 {
            let pct = (f64::from(r) / f64::from(max_r) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8;
            return Some(pct);
        }
    }
    None
}

/// Parse the active clock frequency (in MHz) marked with `*` in `pp_dpm_sclk` or `pp_dpm_mclk`.
///
/// Handles standard Linux `amdgpu` formats such as:
/// ```text
/// 0: 500Mhz
/// 1: 2569Mhz *
/// 2: 2350Mhz
/// ```
pub fn parse_dpm_active_mhz(content: &str) -> Option<u32> {
    for line in content.lines() {
        if !line.contains('*') {
            continue;
        }
        // Strip leading DPM index (e.g. "1: ") if present.
        let payload = line.split_once(':').map(|(_, rhs)| rhs).unwrap_or(line);
        for token in payload.split_whitespace() {
            let clean = token.trim_end_matches('*');
            let lower = clean.to_ascii_lowercase();
            let digits = lower
                .strip_suffix("mhz")
                .or_else(|| lower.strip_suffix("ghz"))
                .unwrap_or(&lower);
            if let Ok(val) = digits.parse::<u32>() {
                return Some(val);
            }
        }
    }
    None
}

/// Extract `KEY=VALUE` from a sysfs `uevent` file.
pub fn parse_uevent_field(content: &str, key: &str) -> Option<String> {
    for line in content.lines() {
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == key {
                let val = v.trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

/// Parse device ID from `PCI_ID=1002:7551`.
pub fn parse_pci_id_device(pci_id: &str) -> Option<u32> {
    let (_, dev_hex) = pci_id.split_once(':')?;
    parse_hex_u32(dev_hex.trim())
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    let clean = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    u32::from_str_radix(clean, 16).ok()
}

fn find_render_minor(drm_dir: &Path) -> Option<u32> {
    let entries = fs::read_dir(drm_dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(num) = name.strip_prefix("renderD") {
            if let Ok(minor) = num.parse::<u32>() {
                return Some(minor);
            }
        }
    }
    None
}

fn find_hwmon_dir(hwmon_root: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(hwmon_root).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

fn read_u64_file(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

fn read_i64_file(path: &Path) -> Option<i64> {
    fs::read_to_string(path).ok()?.trim().parse::<i64>().ok()
}

/// Resolve human-readable AMD GPU model name without invoking external CLIs.
fn resolve_model_name(device_dir: &Path, pci_device_id: Option<u32>) -> String {
    if let Ok(name) = fs::read_to_string(device_dir.join("product_name")) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    if let Some(dev_id) = pci_device_id {
        if let Some(name) = lookup_amd_pci_model(dev_id) {
            return name;
        }
        return format!("AMD GPU (1002:{dev_id:04X})");
    }

    "AMD Radeon GPU".to_string()
}

/// Cached lookup table of AMD (`1002`) device IDs parsed from system `pci.ids`.
fn lookup_amd_pci_model(device_id: u32) -> Option<String> {
    static AMD_PCI_MAP: OnceLock<HashMap<u32, String>> = OnceLock::new();

    let map = AMD_PCI_MAP.get_or_init(|| {
        let mut table = HashMap::new();
        let candidates = [
            "/usr/share/hwdata/pci.ids",
            "/usr/share/misc/pci.ids",
            "/usr/share/pci.ids",
        ];
        let Some(content) = candidates.iter().find_map(|p| fs::read_to_string(p).ok()) else {
            return table;
        };

        let mut in_amd = false;
        for line in content.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if !line.starts_with('\t') {
                in_amd = line.len() >= 5
                    && line[..4].eq_ignore_ascii_case("1002")
                    && line.as_bytes()[4].is_ascii_whitespace();
                continue;
            }
            if in_amd && line.starts_with('\t') && !line.starts_with("\t\t") {
                let rest = line.trim_start_matches('\t');
                if let Some((id_str, raw_name)) = rest.split_once(char::is_whitespace) {
                    if let Ok(id) = u32::from_str_radix(id_str.trim(), 16) {
                        let name = simplify_pci_marketing_name(raw_name.trim());
                        table.insert(id, name);
                    }
                }
            }
        }
        table
    });

    map.get(&device_id).cloned()
}

/// Extract clean marketing name when `pci.ids` formats entries like
/// `"Navi 48 [Radeon AI PRO R9700]"` -> `"Radeon AI PRO R9700"`.
fn simplify_pci_marketing_name(raw: &str) -> String {
    if let (Some(start), Some(end)) = (raw.find('['), raw.rfind(']')) {
        if end > start + 1 {
            let inner = raw[start + 1..end].trim();
            if !inner.is_empty() {
                return inner.to_string();
            }
        }
    }
    raw.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dpm_active_clock_handles_sclk_and_mclk_formats() {
        let sclk = "\
0: 500Mhz 
1: 2569Mhz *
2: 2350Mhz 
";
        assert_eq!(parse_dpm_active_mhz(sclk), Some(2569));

        let mclk = "\
0: 96Mhz 
1: 456Mhz 
5: 1258MHz *
";
        assert_eq!(parse_dpm_active_mhz(mclk), Some(1258));

        let no_star = "\
0: 500Mhz
1: 1800Mhz
";
        assert_eq!(parse_dpm_active_mhz(no_star), None);

        // RDNA4 GFXOFF deep-idle clock format ("S: 0Mhz *")
        let rdna4_idle = "\
S: 0Mhz *
1: 500Mhz 
2: 2350Mhz 
";
        assert_eq!(parse_dpm_active_mhz(rdna4_idle), Some(0));
    }

    #[test]
    fn parse_uevent_and_marketing_name_helpers() {
        let uevent = "\
DRIVER=amdgpu
PCI_CLASS=30000
PCI_ID=1002:7551
PCI_SLOT_NAME=0000:03:00.0
";
        assert_eq!(
            parse_uevent_field(uevent, "PCI_SLOT_NAME").as_deref(),
            Some("0000:03:00.0")
        );
        let id = parse_uevent_field(uevent, "PCI_ID").unwrap();
        assert_eq!(parse_pci_id_device(&id), Some(0x7551));

        assert_eq!(
            simplify_pci_marketing_name("Navi 48 [Radeon AI PRO R9700]"),
            "Radeon AI PRO R9700"
        );
        assert_eq!(
            simplify_pci_marketing_name("Radeon Instinct MI300X"),
            "Radeon Instinct MI300X"
        );
    }

    #[test]
    fn compute_fan_percent_prefers_pwm_then_rpm_ratio() {
        // Real R9700 idle reading: pwm1=38, pwm1_max=255 -> 15%
        assert_eq!(
            compute_fan_percent(Some(38), Some(255), Some(890), Some(6000)),
            Some(15)
        );
        // Missing pwm1 -> fallback to fan1_input / fan1_max
        assert_eq!(
            compute_fan_percent(None, None, Some(3000), Some(6000)),
            Some(50)
        );
        // Passive / iGPU with no fan sensors
        assert_eq!(compute_fan_percent(None, None, None, None), None);
        // Zero-RPM stop
        assert_eq!(
            compute_fan_percent(Some(0), Some(255), Some(0), Some(6000)),
            Some(0)
        );
    }
}
