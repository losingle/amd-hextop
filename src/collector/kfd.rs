//! KFD topology parser for resolving physical Compute Unit (CU) counts
//! directly from `/sys/class/kfd/kfd/topology/nodes/*/properties`.

use std::fs;
use std::path::Path;

/// Fallback CU count when KFD topology is inaccessible.
pub const FALLBACK_CU_COUNT: u32 = 64;

/// Parsed GPU node entry from KFD topology.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KfdNodeInfo {
    pub simd_count: u32,
    pub simd_per_cu: u32,
    pub cu_count: u32,
    pub drm_render_minor: Option<u32>,
    pub device_id: Option<u32>,
}

/// Parse a single `/sys/class/kfd/kfd/topology/nodes/<n>/properties` payload.
///
/// Returns `None` for CPU-only nodes (`simd_count == 0`) or malformed entries.
pub fn parse_kfd_properties(content: &str) -> Option<KfdNodeInfo> {
    let mut simd_count: u32 = 0;
    let mut simd_per_cu: u32 = 0;
    let mut drm_render_minor: Option<u32> = None;
    let mut device_id: Option<u32> = None;

    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val_str) = parts.next() else {
            continue;
        };

        match key {
            "simd_count" => {
                if let Ok(v) = val_str.parse::<u32>() {
                    simd_count = v;
                }
            }
            "simd_per_cu" => {
                if let Ok(v) = val_str.parse::<u32>() {
                    simd_per_cu = v;
                }
            }
            "drm_render_minor" => {
                if let Ok(v) = val_str.parse::<u32>() {
                    if v > 0 {
                        drm_render_minor = Some(v);
                    }
                }
            }
            "device_id" => {
                if let Ok(v) = parse_u32_auto(val_str) {
                    if v > 0 {
                        device_id = Some(v);
                    }
                }
            }
            _ => {}
        }
    }

    if simd_count == 0 || simd_per_cu == 0 {
        return None;
    }

    let cu_count = simd_count / simd_per_cu;
    if cu_count == 0 {
        return None;
    }

    Some(KfdNodeInfo {
        simd_count,
        simd_per_cu,
        cu_count,
        drm_render_minor,
        device_id,
    })
}

fn parse_u32_auto(s: &str) -> Result<u32, std::num::ParseIntError> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16)
    } else {
        s.parse::<u32>()
    }
}

/// Read all GPU KFD topology nodes from `/sys/class/kfd/kfd/topology/nodes`.
/// Never panics if KFD is unavailable or permission-denied.
pub fn load_kfd_nodes() -> Vec<KfdNodeInfo> {
    load_kfd_nodes_from(Path::new("/sys/class/kfd/kfd/topology/nodes"))
}

pub fn load_kfd_nodes_from(nodes_root: &Path) -> Vec<KfdNodeInfo> {
    let Ok(entries) = fs::read_dir(nodes_root) else {
        return Vec::new();
    };

    let mut nodes = Vec::new();
    for entry in entries.flatten() {
        let props_path = entry.path().join("properties");
        let Ok(content) = fs::read_to_string(&props_path) else {
            continue;
        };
        if let Some(info) = parse_kfd_properties(&content) {
            nodes.push(info);
        }
    }
    nodes
}

/// Resolve physical CU count for a DRM card from KFD topology.
///
/// Matches by `drm_render_minor` first (exact 1:1 on multi-GPU identical cards),
/// falling back to PCI `device_id`. Returns `(cu_count, is_estimated)`.
pub fn resolve_cu_count(
    nodes: &[KfdNodeInfo],
    render_minor: Option<u32>,
    pci_device_id: Option<u32>,
) -> (u32, bool) {
    if let Some(minor) = render_minor {
        if let Some(node) = nodes.iter().find(|n| n.drm_render_minor == Some(minor)) {
            return (node.cu_count, false);
        }
    }

    if let Some(dev_id) = pci_device_id {
        if let Some(node) = nodes.iter().find(|n| n.device_id == Some(dev_id)) {
            return (node.cu_count, false);
        }
    }

    (FALLBACK_CU_COUNT, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_kfd_ignores_cpu_node_and_computes_exact_cu_count() {
        let cpu_props = "\
cpu_cores_count 32
simd_count 0
simd_per_cu 0
drm_render_minor 0
device_id 0
";
        assert_eq!(parse_kfd_properties(cpu_props), None);

        let r9700_props = "\
cpu_cores_count 0
simd_count 128
simd_per_cu 2
device_id 30033
drm_render_minor 128
max_engine_clk_fcompute 2350
";
        let node = parse_kfd_properties(r9700_props).expect("valid GPU node");
        assert_eq!(node.simd_count, 128);
        assert_eq!(node.simd_per_cu, 2);
        assert_eq!(node.cu_count, 64);
        assert_eq!(node.drm_render_minor, Some(128));
        assert_eq!(node.device_id, Some(0x7551));

        let igpu_props = "\
simd_count 4
simd_per_cu 2
device_id 5056
drm_render_minor 130
";
        let igpu = parse_kfd_properties(igpu_props).expect("valid iGPU node");
        assert_eq!(igpu.cu_count, 2);
    }

    #[test]
    fn resolve_cu_count_prefers_render_minor_then_device_id_then_fallback() {
        let nodes = vec![
            KfdNodeInfo {
                simd_count: 128,
                simd_per_cu: 2,
                cu_count: 64,
                drm_render_minor: Some(128),
                device_id: Some(0x7551),
            },
            KfdNodeInfo {
                simd_count: 192,
                simd_per_cu: 2,
                cu_count: 96,
                drm_render_minor: Some(129),
                device_id: Some(0x744C),
            },
        ];

        assert_eq!(
            resolve_cu_count(&nodes, Some(129), Some(0x7551)),
            (96, false)
        );
        assert_eq!(resolve_cu_count(&nodes, None, Some(0x7551)), (64, false));
        assert_eq!(
            resolve_cu_count(&nodes, Some(200), Some(0x9999)),
            (FALLBACK_CU_COUNT, true)
        );
        assert_eq!(
            resolve_cu_count(&[], Some(128), Some(0x7551)),
            (FALLBACK_CU_COUNT, true)
        );
    }
}
