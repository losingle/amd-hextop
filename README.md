<div align="center">

# ⬢ amd-hextop

**A high-FPS, zero-flicker Rust TUI telemetry cockpit for Linux AMD GPUs & many-core workstations.**

*Turn raw `sysfs`, `kfd`, `hwmon`, and `procfs` kernel telemetry into a strictly D₆-symmetric 3-layer concentric honeycomb — with zero external CLI polling and near-zero CPU overhead.*

[![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Linux-amdgpu%20%7C%20kfd%20%7C%20hwmon-blue?logo=linux)](https://www.kernel.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-brightgreen.svg)](LICENSE)
[![Overhead](https://img.shields.io/badge/Overhead-%3C0.06%25%20machine%20CPU-00d4ff)](#zero-impact-engineering)

<br />

<img src="assets/hero-4gpu-256t.jpg" alt="amd-hextop monitoring a 128-core 256-thread EPYC workstation and 4x 32 GiB AMD Radeon AI PRO R9700 GPUs on one unified screen" width="100%" />

*One unified screen: **128C/256T CPU Command Deck** (16 CCD Braille SMT matrix + temp/power micro-lines) above **4× 32 GiB Radeon AI PRO R9700** honeycombs simultaneously showing Model Loading, Prefill, Decode (KV-cache), and Cooldown.*

</div>

---

## Why `amd-hextop`?

Standard GPU monitors (`rocm-smi`, `amd-smi`, `nvtop`) dump tables of numbers or shell out to slow subprocesses. When running local LLMs, diffusion pipelines, or multi-GPU training on Linux, what you actually want to see **at a single glance** is:

- **Is my workload compute-bound (Prefill) or memory-bandwidth-bound (Decode)?**
- **Which process owns which slice of my 32 GiB VRAM — and is my KV-cache growing or leaking?**
- **Are all 4 GPUs balanced across power, junction/memory thermals, and fan curves?**
- **Are 3 pinned dataloader threads pegging CCD0 while 125 other threads sit idle?**

`amd-hextop` answers all four in **100 milliseconds**, purely inside your terminal, at **30 FPS**, with **zero external CLI dependencies** and **< 0.06% whole-machine CPU overhead**.

---

## Visual Anatomy

### 1. Strictly D₆-Symmetric 3-Layer Concentric Honeycomb
Every GPU renders a mathematically closed hexagonal crystal invariant under horizontal reflection, vertical reflection, and 60° rotation — zero chopped corners, zero orphan dots:

| Concentric Zone | Hardware Layer | Visual Behavior |
|---|---|---|
| **Inner Core** (`ring 0..=R_cu`) | **Physical CU Reactor** (auto-discovered via KFD topology) | Smooth 24-bit TrueColor thermal/load ramp (cool cyan → electric blue/violet → incandescent amber/crimson) with outward concentric hexagonal pulse waves scaling with GFX % & power draw |
| **Inner & Outer Moats** (`R_cu+1`, `R_cu+3`) | **Optical Isolation Channels** | Clean negative-space rings separating Compute, Memory Bus, and VRAM with crystalline clarity |
| **Middle Ring** (`ring R_cu+2`) | **UMC Memory Bandwidth Bus** | Floating luminous moat with **C₃ / C₆ rotationally symmetric** orbiting packets whose velocity & density scale directly with `mem_busy_percent` — making **Prefill** (blazing core, moderate ring) vs **Decode** (moderate core, saturated racing ring) unmistakable |
| **Outer Shell** (`ring R_cu+4..=R_max`) | **Closed VRAM Capacity Matrix** | Sweeps clockwise from 12 o'clock grouped by PID with deterministic SplitMix64 colors (`System / Kernel / Root` in muted slate, free VRAM in hollow `⬡`). **Delta Flashes**: newly allocated hexes trigger a **500 ms bright white-cyan flash** decaying smoothly into the owner color; freed hexes leave a **300 ms ember fade-out** |

- **Dual Renderers (`v`)**: Switch live between the crisp **Compact TrueColor Glyph Grid** (`⬢`/`◈`/`⬡`) and a **High-Res Braille Vector Canvas** (`2×4` subpixels per terminal cell).
- **1–4 GPUs on One Screen**: Automatically displays **all detected GPUs** (up to 4) simultaneously — 2 GPUs side-by-side, 3 GPUs in a 2×2 grid with a **Cluster Overview & Active GPU Inspector** in the 4th quadrant, and 4 GPUs in a full 2×2 reactor cockpit. Press `z` anytime to zoom into a single card.

### 2. High-Density Many-Core CPU & RAM Command Deck
Designed specifically for modern workstation CPUs with **dozens of cores and 100–256+ hardware threads** (Ryzen 9, Threadripper PRO, EPYC):

- **SMT-Paired Braille Matrix**: Each Braille character naturally pairs a physical core's two hardware threads (`Left = SMT0`, `Right = SMT1`) grouped into **8-core CCD blocks** (`┆`), automatically adapting across 4 density tiers:
  - `≤ 24C` (e.g. 16C/32T): Spacious 2-col/core, 8-level vertical Braille bars
  - `25–64C` (e.g. 64C/128T): 1-col/core, 8-level vertical Braille bars (~71 cols total)
  - `65–128C` (e.g. 128C/256T): Stacked 2-row 4-level Braille matrix (all **256 threads** individually live in ~71 cols)
  - Extreme core counts / narrow terminals: **Peak-preserving bucketing** so a single 100% pinned thread is never averaged away
- **Live Thermal, Power & Fan Telemetry**: Per-GPU **Braille micro-line charts** (`2×4` subpixel connected polylines for Junction + Edge temp and Power W), live **VRAM (`mem`) temp**, and a **rotating fan turbine** (`◴ ◷ ◶ ◵`) whose spin speed tracks real RPM.

---

## Quick Start

### Install with Cargo

```bash
cargo install --git https://github.com/losingle/amd-hextop.git
```

### Build from Source

```bash
git clone https://github.com/losingle/amd-hextop.git
cd amd-hextop
cargo build --release
./target/release/amd-hextop
```

### Try It Instantly (No AMD GPU Required!)

Experience the full animated LLM workload simulator (*Model Loading → Prefill → Decode KV-Cache → Release*) on **any** Linux terminal with TrueColor support:

```bash
# Single 32 GiB / 64-CU GPU simulator
amd-hextop --demo

# 4× 32 GiB GPUs + 64C/128T Threadripper PRO on one unified screen
amd-hextop --demo --demo-gpus 4 --demo-cpu-threads 128

# 4× 32 GiB GPUs + 128C/256T Dual-Socket EPYC (stacked dense Braille matrix)
amd-hextop --demo --demo-gpus 4 --demo-cpu-threads 256
```

> **Tip**: For the sharpest hexagonal rendering, run inside a TrueColor-capable terminal (Ghostty, Kitty, Alacritty, WezTerm, Foot) with a monospace font supporting geometric Unicode glyphs (`⬢`, `◈`, `⬡`, Braille `⠀–⣿`).

---

## Controls & CLI Reference

### Interactive Hotkeys

| Key | Action |
|---|---|
| `q` / `Ctrl+C` | Quit cleanly (always restores cursor, alternate screen & raw mode) |
| `g` | Cycle VRAM hex density (`64 MiB` → `128 MiB` → `256 MiB` closed-ring tiers) |
| `v` | Toggle **Compact Glyph Grid** / **Braille High-Res Vector Canvas** |
| `Tab` | Switch active/focused GPU |
| `z` / `s` | Toggle **Zoom Single-GPU** ↔ **Unified Multi-GPU Screen** |
| `c` | Show / hide top **CPU & RAM Command Deck** |
| `m` | Cycle TrueColor theme (**Cyber Reactor** → **Industrial Amber** → **Matrix Emerald**) |
| `p` | Pause / resume animations |
| `↑` / `↓` or `k` / `j` | Scroll VRAM process list |

### CLI Options

| Flag | Default | Description |
|---|---|---|
| `--demo` | `false` | Launch realistic 32 GiB / 64-CU simulated workload without AMD hardware |
| `--demo-gpus <1-4>` | `1` | Number of simulated GPUs in `--demo` mode |
| `--demo-cpu-threads <N>` | `128` | Number of simulated logical CPU threads in `--demo` mode (`4`–`384`) |
| `--granularity <64\|128\|256>` | `128` | Target MiB per outer-shell VRAM hex cell |
| `--fps <1-120>` | `30` | Target render frame rate |

---

## Zero-Impact Engineering

Monitoring a busy AI workstation must **never** steal CPU cycles or cause inference latency jitter:

| Workload (30 FPS, Release Build) | Single-Thread CPU | Whole-Machine CPU |
|---|---|---|
| **Live 16C/32T Ryzen 9 9950X + 3 AMD GPUs** (`2× R9700 + 610M`) | `0.66%` user / `1.00%` sys | **`0.052%`** |
| **Simulated 64C/128T + 4× 32 GiB GPUs** | `0.99%` total | **`0.031%`** |
| **Simulated 128C/256T + 4× 32 GiB GPUs** | `0.99%` total | **`0.031%`** |

How we achieve this:
- **Strict Thread Decoupling**: Background `collector` thread (4 Hz) publishes immutable `Arc<SystemSnapshot>` via `RwLock`; the 30 FPS `renderer` never performs filesystem I/O.
- **Zero External Subprocesses**: Never spawns `amd-smi`, `rocm-smi`, `lspci`, or `sensors`.
- **Zero C6 Core Wakeups**: Static CPU/SMT topology, `hwmon`, and `RAPL` paths are discovered once at startup; polling performs a single `/proc/stat` read (reusable buffer) and **never** polls 128–256 per-core `cpufreq` files.
- **Smart Syscall Discipline**: `/proc/<pid>/fdinfo` is pre-filtered by fast `readlink` (`/dev/dri/*`) and throttled to 1 Hz; terminal output is wrapped in a 64 KiB `BufWriter` so every frame flushes in a single `write()` syscall.
- **Bulletproof Terminal Hygiene**: Custom `std::panic::set_hook` + RAII `TerminalGuard` guarantee clean cursor & alternate-screen restoration on normal exit, `Ctrl+C`, or unexpected panics.

---

## Linux Kernel Data Sources

All telemetry is read directly from standard Linux kernel virtual filesystems (gracefully degrading when optional sensors are absent or permission-restricted):

- **GPU Discovery & Identity**: `/sys/class/drm/card[0-9]*/device/{vendor,uevent,drm/renderD*}` + `/usr/share/hwdata/pci.ids`
- **Physical CU Count**: `/sys/class/kfd/kfd/topology/nodes/*/properties` (`simd_count / simd_per_cu`, matched via `drm_render_minor`)
- **GPU Live Telemetry**: `mem_info_vram_{total,used}`, `gpu_busy_percent`, `mem_busy_percent`, `pp_dpm_{sclk,mclk}`, `hwmon/hwmon*/{power1_average,power1_input,power1_cap,temp*_input,fan1_input,fan1_max,pwm1,pwm1_max}`
- **Per-Process VRAM**: `/proc/<pid>/fdinfo/*` (`drm-driver: amdgpu`, correlated by `drm-pdev`, deduplicated per `(pid, drm-client-id)`) + synthetic `System / Kernel / Root` attribution (`>= 4 MiB`)
- **Host CPU & RAM**: `/proc/stat`, `/proc/meminfo`, `/proc/loadavg`, `/sys/devices/system/cpu/cpu*/topology/thread_siblings_list`, `hwmon` (`k10temp` / `zenpower` / `coretemp`), and `/sys/class/powercap/intel-rapl:0/energy_uj`

---

## Windows Data Sources

The Windows backend (`collector/cpu_win.rs`, `collector/adlx.rs`, PDH) fills the
same panels from native Win32 APIs. Every value is measured; nothing is
estimated, and no value is back-filled from a secondary source.

- **GPU Discovery & Identity**: DXGI adapter enumeration (`LUID`, vendor/device id, `qwMemorySize` from the display-adapter registry key)
- **GPU Live Telemetry**: ADLX — `GPUUsage`, `GPUTemperature`, `GPUHotspotTemperature`, `GPUPower`, `GPUBoardPower`, SCLK/MCLK, fan where the board exposes it
- **Per-Process VRAM**: PDH `\GPU Process Memory(*)\Dedicated Usage` with `\GPU Adapter Memory(*)\Dedicated Usage`, per-PID naming via `K32GetModuleBaseNameW`
- **Host CPU**: `NtQuerySystemInformation(SystemProcessorPerformanceInformation)` for per-logical-CPU idle/kernel/user time, `GetLogicalProcessorInformationEx(RelationProcessorCore)` for the physical-core/SMT map, `CallNtPowerInformation(ProcessorInformation)` for the current clock, and the registry `ProcessorNameString` for the model
- **System RAM**: `GlobalMemoryStatusEx`

### Not Available on Windows (by OS design)

These fields stay empty or zero. There is no Windows API that measures them, and
the backend deliberately does not synthesise a substitute:

| Field | Reason |
| --- | --- |
| `mem_busy_percent` | WDDM exposes no memory-bus utilisation counter. Deriving it from `VRAM used` deltas would be a heuristic, not a measurement, so it is left empty. |
| `temp_c`, `ccd_temps_c` (CPU) | No official user-mode API for CPU thermal sensors. `MSAcpi_ThermalZoneTemperature` returns the ACPI thermal zone (often 0 or unavailable), not die/per-core temperature. Vendor agents (Ryzen Master, HWiNFO) are out of scope. |
| `power_watts` (CPU) | Windows has no RAPL-equivalent exposed to user mode; same vendor-agent constraint. |
| `iowait_percent` | Windows has no iowait accounting — `% Idle Time` already folds in disk wait. |
| `load_avg` | Windows has no load-average concept; the metric does not exist in Win32. |
| `fan_rpm`, `fan_percent` | Board-dependent; ADLX reports `supported = false` on most iGPUs/APUs. |
| `cu_count` (authoritative) | ADLX does not expose compute-unit counts. The value comes from a `DeviceId` lookup table and is flagged `estimated = true`. |

GPU hotspot/junction temperature is reported when ADLX supports it (typically
discrete cards); on APUs the driver returns unsupported and the field stays
empty — matching the Linux backend, where the corresponding `hwmon` channel is
also absent.

---

## Project Architecture

```text
src/
├── main.rs                  # CLI parsing, panic hook, RAII 64 KiB buffered terminal, 30 FPS event loop
├── hex.rs                   # D6-symmetric axial hex geometry, closed ring snapping & projections
├── state.rs                 # AppState, SplitMix64 PID colors, phase integrators, flash decay & histories
├── collector/
│   ├── mod.rs               # Detached 4 Hz collector thread & immutable SystemSnapshot
│   ├── sysfs.rs             # Multi-GPU DRM auto-discovery, hwmon (power/temps/fan), DPM clocks, pci.ids
│   ├── kfd.rs               # KFD topology physical CU resolver
│   ├── procfs.rs            # /proc/<pid>/fdinfo VRAM attribution & drm-client-id deduplication
│   ├── cpu.rs               # Zero-overhead /proc/stat, /proc/meminfo, k10temp/coretemp, RAPL & SMT map
│   └── demo.rs              # 1–4 GPU LLM inference & 32–256T workstation workload simulator
└── ui/
    ├── mod.rs               # Responsive 1–4 GPU unified cockpit & optional CPU deck dispatcher
    ├── theme.rs             # 24-bit TrueColor themes (Cyber Reactor, Industrial Amber, Matrix Emerald)
    ├── format.rs            # Shared meter bars, compact formatters, inline Braille trends & process table
    ├── sparkline.rs         # 2×4 subpixel TrueColor Braille micro-line chart rasterizer
    ├── honeycomb.rs         # 3-layer D6 honeycomb widget (Compact Glyph & Braille Canvas)
    ├── cpu.rs               # Adaptive many-core Braille CPU & RAM Command Deck
    ├── hud.rs               # Single-GPU Telemetry HUD, Trend Panel, Process Legend & Status Bar
    └── tile.rs              # Multi-GPU cockpit tile sidebar, compact strip & 3-GPU Cluster Inspector
```

---

## Development & Verification

```bash
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

---

## License

Released under the [MIT License](LICENSE).
