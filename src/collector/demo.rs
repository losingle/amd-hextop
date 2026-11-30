//! Realistic simulated AMD GPU telemetry generator for `--demo` mode.
//!
//! Cycles continuously through realistic LLM inference phases:
//! 1. Model Loading: rapid outer-shell spiral fill + bright white-cyan flashes
//! 2. Prefill: high core GFX (88–99%), heavy power/temp, moderate UMC bus
//! 3. Decode: moderate GFX, saturated UMC bus ring (85–98%) + steady KV-cache growth
//! 4. Release: rapid VRAM deallocation triggering 300 ms dim ember fade-outs

use std::time::Instant;

use super::cpu::{CoreLoad, CpuSnapshot};
#[cfg(target_os = "linux")]
use super::procfs::finalize_gpu_processes;
#[cfg(target_os = "windows")]
use super::windows::finalize_gpu_processes;
use super::{GpuSnapshot, ProcessVram, SystemSnapshot};

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const TOTAL_VRAM_32G: u64 = 32 * GIB;

/// Full duration of one simulated LLM workload cycle (seconds).
const CYCLE_SECONDS: f64 = 30.0;

pub struct DemoSimulator {
    start_time: Instant,
    gpu_count: usize,
    cpu_threads: usize,
}

impl DemoSimulator {
    pub fn new(gpu_count: usize, cpu_threads: usize) -> Self {
        Self {
            start_time: Instant::now(),
            gpu_count: gpu_count.clamp(1, 4),
            cpu_threads: cpu_threads.clamp(4, 384),
        }
    }

    pub fn sample(&self) -> SystemSnapshot {
        let elapsed = self.start_time.elapsed().as_secs_f64();
        let mut gpus = Vec::with_capacity(self.gpu_count);
        let mut primary_phase = String::new();

        for idx in 0..self.gpu_count {
            // Evenly stagger phases across up to 4 GPUs so every card showcases a live distinct state.
            let phase_offset = (idx as f64) * (CYCLE_SECONDS / (self.gpu_count.max(1) as f64));
            let (gpu, phase_name) = build_demo_gpu(idx, elapsed + phase_offset);
            if idx == 0 {
                primary_phase = phase_name.to_string();
            }
            gpus.push(gpu);
        }

        let cpu = build_demo_cpu(self.cpu_threads, elapsed);

        SystemSnapshot {
            timestamp: Instant::now(),
            cpu,
            gpus,
            demo_phase: Some(primary_phase),
        }
    }
}

fn build_demo_cpu(logical_threads: usize, t_abs: f64) -> CpuSnapshot {
    let physical_cores = (logical_threads / 2).max(1);
    let model_name = match logical_threads {
        0..=32 => "AMD Ryzen 9 9950X (Demo)",
        33..=64 => "AMD Threadripper 7970X (Demo)",
        65..=128 => "AMD Threadripper PRO 7985WX (Demo)",
        129..=192 => "AMD Threadripper PRO 7995WX (Demo)",
        _ => "AMD EPYC 9754 Dual-Socket (Demo)",
    };

    // Simulate realistic multi-CCD workstation workload:
    // CCD0 runs pinned inference/tokenizer threads, CCD1-2 run dataloader bursts,
    // remaining CCDs handle background orchestration waves.
    let mut core_loads = Vec::with_capacity(physical_cores);
    let mut load_sum = 0.0_f64;

    for core in 0..physical_cores {
        let ccd = core / 8;
        let in_ccd = core % 8;
        let phase = t_abs * 1.15 + (core as f64) * 0.37;

        let base = match ccd % 4 {
            0 => {
                // Hot tokenizer / inference coordinator cores
                let burst = ((t_abs * 0.45 + in_ccd as f64 * 0.5).sin() * 0.5 + 0.5).powf(1.3);
                35.0 + 62.0 * burst
            }
            1 => {
                // Dataloader / decompression workers pulsing in waves
                let wave = (phase * 0.8).sin() * 0.5 + 0.5;
                18.0 + 68.0 * wave
            }
            2 => {
                // Sparse single-thread spikes amidst light load
                if (core + (t_abs as usize)).is_multiple_of(7) {
                    78.0 + 18.0 * (phase.sin() * 0.5 + 0.5)
                } else {
                    6.0 + 20.0 * (phase.cos() * 0.5 + 0.5)
                }
            }
            _ => 8.0 + 30.0 * ((phase * 0.6).sin() * 0.5 + 0.5),
        };

        let primary_pct = base.clamp(2.0, 99.0) as f32;
        let sib_delta = ((phase * 1.9).cos() * 24.0) - 8.0;
        let sibling_pct = (base + sib_delta).clamp(1.0, 98.0) as f32;
        let peak_pct = primary_pct.max(sibling_pct);

        load_sum += f64::from(primary_pct) + f64::from(sibling_pct);
        core_loads.push(CoreLoad {
            primary_pct,
            sibling_pct: Some(sibling_pct),
            peak_pct,
        });
    }

    let total_busy = (load_sum / ((physical_cores * 2) as f64)).clamp(1.0, 99.0) as f32;
    let sys_pct = (total_busy * 0.14).clamp(0.5, 22.0);
    let iowait_pct = (1.2 + (t_abs * 0.5).sin().abs() as f32 * 2.4).clamp(0.2, 8.0);

    let temp_c = 44.0 + (total_busy / 100.0) * 41.0 + (t_abs * 0.4).sin() as f32 * 2.0;
    let ccd_count = (physical_cores / 8).clamp(1, 4);
    let ccd_temps_c: Vec<f32> = (0..ccd_count)
        .map(|i| temp_c - 3.5 - (i as f32) * 1.4)
        .collect();
    let max_tdp = if physical_cores >= 64 { 350.0 } else { 200.0 };
    let power_watts = 52.0 + (total_busy / 100.0) * (max_tdp - 52.0);
    let freq_ghz = 4.15 + (1.0 - total_busy / 100.0) * 1.25;

    let mem_total_gib = if physical_cores >= 64 { 256 } else { 192 };
    let mem_total_bytes = mem_total_gib * GIB;
    let mem_used_gib = (mem_total_gib as f64) * (0.28 + 0.08 * ((t_abs * 0.25).sin() * 0.5 + 0.5));
    let mem_used_bytes = (mem_used_gib * (GIB as f64)) as u64;

    let load_base = (total_busy / 100.0) * (physical_cores as f32) * 0.85;

    CpuSnapshot {
        model_name: model_name.to_string(),
        physical_cores,
        logical_threads: physical_cores * 2,
        total_busy_percent: total_busy,
        sys_percent: sys_pct,
        iowait_percent: iowait_pct,
        core_loads,
        temp_c: Some(temp_c),
        ccd_temps_c,
        power_watts: Some(power_watts),
        freq_ghz: Some(freq_ghz),
        load_avg: (load_base, load_base * 0.92, load_base * 0.84),
        mem_total_bytes,
        mem_used_bytes,
    }
}

fn build_demo_gpu(idx: usize, t_abs: f64) -> (GpuSnapshot, &'static str) {
    let t = t_abs % CYCLE_SECONDS;
    let wave = (t_abs * 1.7 + idx as f64).sin();

    // Base process PIDs distinct per GPU index so colors are stable and distinct.
    let llm_pid = 42100 + (idx as u32) * 10;
    let aux_pid = 42104 + (idx as u32) * 10;
    let ui_pid = 1842 + (idx as u32) * 3;

    let llm_name = match idx {
        0 => "ferrite-tp0",
        1 => "ferrite-tp1",
        2 => "vllm-tp2",
        _ => "vllm-tp3",
    };
    let aux_name = match idx {
        0 => "embed-worker",
        1 => "kv-offload-d",
        2 => "rerank-srv",
        _ => "pytorch-eval",
    };

    let (
        phase_name,
        llm_vram_mib,
        aux_vram_mib,
        ui_vram_mib,
        sys_vram_mib,
        gpu_busy,
        mem_busy,
        sclk,
        mclk,
        power_w,
        edge_c,
        junc_c,
    ) = if t < 6.0 {
        // Phase 1: Model Loading (0s .. 6s)
        // Stepped weight shard loading -> triggers sweeping white-cyan allocation flashes!
        let p = t / 6.0;
        let shards = (p * 12.0).floor() / 12.0;
        let llm_mib = 1024.0 + shards * 18432.0; // 1 GiB -> 19 GiB
        let aux_mib = if p > 0.45 { 1792.0 } else { 512.0 };
        let gfx = (18.0 + p * 26.0 + wave * 4.0).clamp(10.0, 55.0);
        let umc = (48.0 + p * 26.0 + wave * 5.0).clamp(35.0, 80.0);
        let pwr = 115.0 + p * 110.0 + wave * 8.0;
        let edge = 42.0 + p * 12.0;
        let junc = 54.0 + p * 18.0;
        (
            "Model Loading",
            llm_mib,
            aux_mib,
            384.0,
            280.0,
            gfx,
            umc,
            (1550.0 + p * 650.0) as u32,
            1124,
            pwr,
            edge,
            junc,
        )
    } else if t < 13.0 {
        // Phase 2: Prefill (6s .. 13s)
        // Compute-bound: saturated CU reactor (88-99% GFX), amber-crimson heat, moderate UMC.
        let p = (t - 6.0) / 7.0;
        let activation_steps = (p * 5.0).floor() * 384.0;
        let llm_mib = 19456.0 + activation_steps; // ~19 GiB -> 21 GiB
        let aux_mib = 2048.0 + ((t_abs * 0.8).sin() > 0.2) as u8 as f64 * 512.0;
        let gfx = (92.0 + wave * 6.5).clamp(86.0, 99.0);
        let umc = (36.0 + p * 14.0 + wave * 5.0).clamp(28.0, 52.0);
        let pwr = 355.0 + p * 48.0 + wave * 12.0;
        let edge = 56.0 + p * 12.0;
        let junc = 76.0 + p * 18.0 + wave * 2.0;
        (
            "Prefill (Compute)",
            llm_mib,
            aux_mib,
            384.0,
            320.0,
            gfx,
            umc,
            (2480.0 + wave * 110.0) as u32,
            1258,
            pwr,
            edge,
            junc,
        )
    } else if t < 24.0 {
        // Phase 3: Decode (13s .. 24s)
        // Bandwidth-bound: moderate CU load, saturated UMC bus (85-98%), steady KV-cache growth!
        let p = (t - 13.0) / 11.0;
        let kv_steps = (p * 14.0).floor() * 512.0; // steady +512 MiB KV-cache growth!
        let llm_mib = 21248.0 + kv_steps; // ~20.75 GiB -> 27.75 GiB
        let aux_mib = 2560.0 + if (t as u32) % 4 < 2 { 512.0 } else { 0.0 };
        let gfx = (46.0 + wave * 10.0).clamp(32.0, 62.0);
        let umc = (91.0 + wave * 6.0).clamp(84.0, 99.0);
        let pwr = 255.0 + wave * 22.0;
        let edge = 60.0 + wave * 2.5;
        let junc = 82.0 + wave * 3.5;
        (
            "Decode (KV-Cache)",
            llm_mib,
            aux_mib,
            384.0,
            340.0,
            gfx,
            umc,
            (2150.0 + wave * 140.0) as u32,
            1258,
            pwr,
            edge,
            junc,
        )
    } else {
        // Phase 4: Release (24s .. 30s)
        // Rapid VRAM deallocation -> triggers dramatic 300 ms ember fade-out trails!
        let p = (t - 24.0) / 6.0;
        let drop_steps = (p * 10.0).floor() / 10.0;
        let llm_mib = ((1.0 - drop_steps) * 26000.0).max(512.0);
        let aux_mib = if p < 0.35 { 1536.0 } else { 0.0 };
        let gfx = ((1.0 - p) * 14.0 + 3.0).clamp(2.0, 18.0);
        let umc = ((1.0 - p) * 18.0 + 4.0).clamp(3.0, 24.0);
        let pwr = 38.0 + (1.0 - p) * 90.0;
        let edge = 40.0 + (1.0 - p) * 18.0;
        let junc = 48.0 + (1.0 - p) * 26.0;
        (
            "Release (Cooldown)",
            llm_mib,
            aux_mib,
            384.0,
            240.0,
            gfx,
            umc,
            (500.0 + (1.0 - p) * 900.0) as u32,
            if p > 0.5 { 96 } else { 456 },
            pwr,
            edge,
            junc,
        )
    };

    let mut raw_procs = vec![
        ProcessVram {
            pid: llm_pid,
            name: llm_name.to_string(),
            vram_bytes: (llm_vram_mib as u64) * MIB,
            is_system: false,
        },
        ProcessVram {
            pid: ui_pid,
            name: "Hyprland".to_string(),
            vram_bytes: (ui_vram_mib as u64) * MIB,
            is_system: false,
        },
    ];
    if aux_vram_mib > 0.0 {
        raw_procs.push(ProcessVram {
            pid: aux_pid,
            name: aux_name.to_string(),
            vram_bytes: (aux_vram_mib as u64) * MIB,
            is_system: false,
        });
    }

    let proc_sum: u64 = raw_procs.iter().map(|p| p.vram_bytes).sum();
    let vram_used_bytes = (proc_sum + (sys_vram_mib as u64) * MIB).min(TOTAL_VRAM_32G);
    let processes = finalize_gpu_processes(raw_procs, vram_used_bytes);

    let mem_temp = ((edge_c + junc_c) * 0.5 + 4.0 + (mem_busy / 100.0) * 10.0).clamp(32.0, 92.0);
    // Fan curve follows junction & memory temperature with realistic R9700 RPM envelope (900..6000 RPM).
    let thermal_drive = ((junc_c - 42.0) / 55.0).clamp(0.0, 1.0);
    let fan_pct = (15.0 + thermal_drive * 52.0 + wave * 1.5).clamp(15.0, 95.0);
    let fan_rpm = (fan_pct / 100.0 * 6000.0).round() as u32;

    let snapshot = GpuSnapshot {
        card_name: format!("card{}", idx + 1),
        pci_slot: format!("0000:{:02x}:00.0", 3 + idx * 4),
        model_name: "Radeon AI PRO R9700 (Demo)".to_string(),
        cu_count: 64,
        cu_estimated: false,
        vram_total_bytes: TOTAL_VRAM_32G,
        vram_used_bytes,
        gpu_busy_percent: Some(gpu_busy.round() as u8),
        mem_busy_percent: Some(mem_busy.round() as u8),
        sclk_mhz: Some(sclk),
        mclk_mhz: Some(mclk),
        power_watts: Some(power_w as f32),
        power_cap_watts: Some(330.0),
        edge_temp_c: Some(edge_c as f32),
        junction_temp_c: Some(junc_c as f32),
        mem_temp_c: Some(mem_temp as f32),
        fan_rpm: Some(fan_rpm),
        fan_max_rpm: Some(6000),
        fan_percent: Some(fan_pct.round() as u8),
        processes,
    };

    (snapshot, phase_name)
}
