//! ADLX (AMD Device Library eXtra) reader for GPU temperature, power and clocks.
//!
//! ADLX ships with the Radeon driver (`amdadlx64.dll`, or `adlx64.dll` on older
//! releases) and is AMD's supported path for monitoring. Compared with the PDH
//! path in the parent module it also reports edge/hotspot temperature, package
//! power, fan RPM and clocks, none of which WDDM exposes.
//!
//! Everything here is best-effort: a missing driver library, an incompatible
//! ADLX runtime or a metric the chip does not report all degrade to `None`
//! rather than failing the collector.
//!
//! Layout notes: ADLX interfaces are plain vtables. `IADLXSystem` is not an
//! `IADLXInterface` (no Acquire/Release), every other interface starts with
//! Acquire/Release/QueryInterface. Method order below follows
//! `SDK/Include/{ISystem,IPerformanceMonitoring}.h` from the ADLX SDK.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LoadLibraryW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

type Result32 = i32;
const ADLX_OK: Result32 = 0;

/// One ADLX GPU sample.
#[derive(Clone, Debug, Default)]
pub struct AdlxGpuSample {
    pub name: String,
    pub pnp_string: String,
    pub edge_temp_c: Option<f32>,
    pub junction_temp_c: Option<f32>,
    pub power_watts: Option<f32>,
    pub board_power_watts: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub sclk_mhz: Option<u32>,
    pub mclk_mhz: Option<u32>,
    pub usage_percent: Option<u8>,
}

#[repr(C)]
struct IADLXSystem {
    vtbl: *const IADLXSystemVtbl,
}

#[repr(C)]
struct IADLXSystemVtbl {
    get_hybrid_graphics_type: unsafe extern "system" fn(*mut IADLXSystem, *mut c_void) -> Result32,
    get_gpus: unsafe extern "system" fn(*mut IADLXSystem, *mut *mut IADLXGPUList) -> Result32,
    query_interface:
        unsafe extern "system" fn(*mut IADLXSystem, *const u16, *mut *mut c_void) -> Result32,
    get_displays_services:
        unsafe extern "system" fn(*mut IADLXSystem, *mut *mut c_void) -> Result32,
    get_desktops_services:
        unsafe extern "system" fn(*mut IADLXSystem, *mut *mut c_void) -> Result32,
    get_gpus_changed_handling:
        unsafe extern "system" fn(*mut IADLXSystem, *mut *mut c_void) -> Result32,
    enable_log:
        unsafe extern "system" fn(*mut IADLXSystem, i32, i32, *mut c_void, *const u16) -> Result32,
    get_3d_settings_services:
        unsafe extern "system" fn(*mut IADLXSystem, *mut *mut c_void) -> Result32,
    get_gpu_tuning_services:
        unsafe extern "system" fn(*mut IADLXSystem, *mut *mut c_void) -> Result32,
    get_performance_monitoring_services:
        unsafe extern "system" fn(*mut IADLXSystem, *mut *mut IADLXPerfServices) -> Result32,
    total_system_ram: unsafe extern "system" fn(*mut IADLXSystem, *mut u32) -> Result32,
    get_i2c:
        unsafe extern "system" fn(*mut IADLXSystem, *mut c_void, *mut *mut c_void) -> Result32,
}

#[repr(C)]
struct IADLXGPUList {
    vtbl: *const IADLXGPUListVtbl,
}

#[repr(C)]
struct IADLXGPUListVtbl {
    acquire: unsafe extern "system" fn(*mut IADLXGPUList) -> i32,
    release: unsafe extern "system" fn(*mut IADLXGPUList) -> i32,
    query_interface:
        unsafe extern "system" fn(*mut IADLXGPUList, *const u16, *mut *mut c_void) -> Result32,
    size: unsafe extern "system" fn(*mut IADLXGPUList) -> u32,
    empty: unsafe extern "system" fn(*mut IADLXGPUList) -> u8,
    begin: unsafe extern "system" fn(*mut IADLXGPUList) -> u32,
    end: unsafe extern "system" fn(*mut IADLXGPUList) -> u32,
    at: unsafe extern "system" fn(*mut IADLXGPUList, u32, *mut *mut c_void) -> Result32,
}

#[repr(C)]
struct IADLXGpu {
    vtbl: *const IADLXGpuVtbl,
}

#[repr(C)]
struct IADLXGpuVtbl {
    acquire: unsafe extern "system" fn(*mut IADLXGpu) -> i32,
    release: unsafe extern "system" fn(*mut IADLXGpu) -> i32,
    query_interface: unsafe extern "system" fn(*mut IADLXGpu, *const u16, *mut *mut c_void) -> Result32,
    vendor_id: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    asic_family_type: unsafe extern "system" fn(*mut IADLXGpu, *mut c_void) -> Result32,
    gpu_type: unsafe extern "system" fn(*mut IADLXGpu, *mut c_void) -> Result32,
    is_external: unsafe extern "system" fn(*mut IADLXGpu, *mut u8) -> Result32,
    name: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    driver_path: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    pnp_string: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    has_desktops: unsafe extern "system" fn(*mut IADLXGpu, *mut u8) -> Result32,
    total_vram: unsafe extern "system" fn(*mut IADLXGpu, *mut u32) -> Result32,
    vram_type: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    bios_info:
        unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8, *mut *const i8, *mut *const i8) -> Result32,
    device_id: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    revision_id: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    sub_system_id: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    sub_system_vendor_id: unsafe extern "system" fn(*mut IADLXGpu, *mut *const i8) -> Result32,
    unique_id: unsafe extern "system" fn(*mut IADLXGpu, *mut i32) -> Result32,
}

#[repr(C)]
struct IADLXPerfServices {
    vtbl: *const IADLXPerfServicesVtbl,
}

#[repr(C)]
struct IADLXPerfServicesVtbl {
    acquire: unsafe extern "system" fn(*mut IADLXPerfServices) -> i32,
    release: unsafe extern "system" fn(*mut IADLXPerfServices) -> i32,
    query_interface:
        unsafe extern "system" fn(*mut IADLXPerfServices, *const u16, *mut *mut c_void) -> Result32,
    get_sampling_interval_range:
        unsafe extern "system" fn(*mut IADLXPerfServices, *mut c_void) -> Result32,
    set_sampling_interval: unsafe extern "system" fn(*mut IADLXPerfServices, i32) -> Result32,
    get_sampling_interval: unsafe extern "system" fn(*mut IADLXPerfServices, *mut i32) -> Result32,
    get_max_history_range: unsafe extern "system" fn(*mut IADLXPerfServices, *mut c_void) -> Result32,
    set_max_history: unsafe extern "system" fn(*mut IADLXPerfServices, i32) -> Result32,
    get_max_history: unsafe extern "system" fn(*mut IADLXPerfServices, *mut i32) -> Result32,
    clear_history: unsafe extern "system" fn(*mut IADLXPerfServices) -> Result32,
    get_current_history_size: unsafe extern "system" fn(*mut IADLXPerfServices, *mut i32) -> Result32,
    start_tracking: unsafe extern "system" fn(*mut IADLXPerfServices) -> Result32,
    stop_tracking: unsafe extern "system" fn(*mut IADLXPerfServices) -> Result32,
    get_all_metrics_history:
        unsafe extern "system" fn(*mut IADLXPerfServices, i32, i32, *mut *mut c_void) -> Result32,
    get_gpu_metrics_history: unsafe extern "system" fn(
        *mut IADLXPerfServices,
        *mut IADLXGpu,
        i32,
        i32,
        *mut *mut c_void,
    ) -> Result32,
    get_system_metrics_history:
        unsafe extern "system" fn(*mut IADLXPerfServices, i32, i32, *mut *mut c_void) -> Result32,
    get_fps_history:
        unsafe extern "system" fn(*mut IADLXPerfServices, i32, i32, *mut *mut c_void) -> Result32,
    get_current_all_metrics:
        unsafe extern "system" fn(*mut IADLXPerfServices, *mut *mut IADLXAllMetrics) -> Result32,
    get_current_gpu_metrics: unsafe extern "system" fn(
        *mut IADLXPerfServices,
        *mut IADLXGpu,
        *mut *mut IADLXGpuMetrics,
    ) -> Result32,
    get_current_system_metrics:
        unsafe extern "system" fn(*mut IADLXPerfServices, *mut *mut c_void) -> Result32,
}

#[repr(C)]
struct IADLXAllMetrics {
    vtbl: *const IADLXAllMetricsVtbl,
}

#[repr(C)]
struct IADLXAllMetricsVtbl {
    acquire: unsafe extern "system" fn(*mut IADLXAllMetrics) -> i32,
    release: unsafe extern "system" fn(*mut IADLXAllMetrics) -> i32,
    query_interface:
        unsafe extern "system" fn(*mut IADLXAllMetrics, *const u16, *mut *mut c_void) -> Result32,
    time_stamp: unsafe extern "system" fn(*mut IADLXAllMetrics, *mut i64) -> Result32,
    get_system_metrics: unsafe extern "system" fn(*mut IADLXAllMetrics, *mut *mut c_void) -> Result32,
    get_fps: unsafe extern "system" fn(*mut IADLXAllMetrics, *mut *mut c_void) -> Result32,
    get_gpu_metrics:
        unsafe extern "system" fn(*mut IADLXAllMetrics, *mut IADLXGpu, *mut *mut IADLXGpuMetrics) -> Result32,
}

#[repr(C)]
struct IADLXGpuMetrics {
    vtbl: *const IADLXGpuMetricsVtbl,
}

#[repr(C)]
struct IADLXGpuMetricsVtbl {
    acquire: unsafe extern "system" fn(*mut IADLXGpuMetrics) -> i32,
    release: unsafe extern "system" fn(*mut IADLXGpuMetrics) -> i32,
    query_interface:
        unsafe extern "system" fn(*mut IADLXGpuMetrics, *const u16, *mut *mut c_void) -> Result32,
    time_stamp: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut i64) -> Result32,
    gpu_usage: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut f64) -> Result32,
    gpu_clock_speed: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut i32) -> Result32,
    gpu_vram_clock_speed: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut i32) -> Result32,
    gpu_temperature: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut f64) -> Result32,
    gpu_hotspot_temperature: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut f64) -> Result32,
    gpu_power: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut f64) -> Result32,
    gpu_total_board_power: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut f64) -> Result32,
    gpu_fan_speed: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut i32) -> Result32,
    gpu_vram: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut i32) -> Result32,
    gpu_voltage: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut i32) -> Result32,
    gpu_intake_temperature: unsafe extern "system" fn(*mut IADLXGpuMetrics, *mut f64) -> Result32,
}

type AdlxInitializeFn = unsafe extern "C" fn(u64, *mut *mut IADLXSystem) -> Result32;
type AdlxTerminateFn = unsafe extern "C" fn() -> Result32;

fn make_version(major: u64, minor: u64, release: u64, build: u64) -> u64 {
    (major << 48) | (minor << 32) | (release << 16) | build
}

struct State {
    system: *mut IADLXSystem,
    perf: *mut IADLXPerfServices,
    gpus: Vec<(*mut IADLXGpu, String, String)>,
    terminate: AdlxTerminateFn,
}

unsafe impl Send for State {}

static STATE: OnceLock<Mutex<Option<State>>> = OnceLock::new();
static LAST_ERROR: OnceLock<Mutex<String>> = OnceLock::new();

fn note(msg: String) {
    let cell = LAST_ERROR.get_or_init(|| Mutex::new(String::new()));
    if let Ok(mut guard) = cell.lock() {
        guard.push_str(&msg);
        guard.push('\n');
    }
}

/// Why ADLX is unavailable, for `--probe` diagnostics.
pub fn last_error() -> String {
    LAST_ERROR
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copy a NUL-terminated narrow string the driver owns.
unsafe fn cstr(ptr: *const i8) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let bytes = std::slice::from_raw_parts(ptr as *const u8, len);
    String::from_utf8_lossy(bytes).into_owned()
}

fn load_library() -> Option<*mut c_void> {
    for name in ["amdadlx64.dll", "adlx64.dll"] {
        let name_w = wide(name);
        let handle = unsafe { LoadLibraryExW(name_w.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if !handle.is_null() {
            return Some(handle);
        }
        // Fall back to the plain search order too.
        let handle = unsafe { LoadLibraryW(name_w.as_ptr()) };
        if !handle.is_null() {
            return Some(handle);
        }
    }
    None
}

fn init_state() -> Option<State> {
    // ADLX is COM-based: without an apartment the driver init fails silently.
    let _ = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED as u32) };
    let module = load_library()?;
    let init_ptr = unsafe { GetProcAddress(module, c"ADLXInitialize".as_ptr() as *const u8) }?;
    let terminate_ptr = unsafe { GetProcAddress(module, c"ADLXTerminate".as_ptr() as *const u8) };
    let init: AdlxInitializeFn = unsafe { std::mem::transmute(init_ptr) };
    let terminate: AdlxTerminateFn = match terminate_ptr {
        Some(p) => unsafe { std::mem::transmute(p) },
        None => return None,
    };

    // The SDK is 2.0.0.125; drivers in the field ship 1.x. ADLX is documented as
    // forward/backward compatible, so try newest first and fall back.
    let mut system: *mut IADLXSystem = std::ptr::null_mut();
    let mut ok = false;
    for version in [
        make_version(2, 0, 0, 125),
        make_version(1, 5, 0, 0),
        make_version(1, 1, 0, 0),
        make_version(1, 0, 0, 0),
    ] {
        let rc = unsafe { init(version, &mut system) };
        note(format!(
            "ADLXInitialize({}.{}.{}.{}) rc=0x{rc:08X} system_null={}",
            version >> 48,
            (version >> 32) & 0xFFFF,
            (version >> 16) & 0xFFFF,
            version & 0xFFFF,
            system.is_null()
        ));
        if rc == ADLX_OK && !system.is_null() {
            ok = true;
            break;
        }
    }
    if !ok {
        return None;
    }

    let vtbl = unsafe { (*system).vtbl };
    let mut perf: *mut IADLXPerfServices = std::ptr::null_mut();
    let rc = unsafe { ((*vtbl).get_performance_monitoring_services)(system, &mut perf) };
    if rc != ADLX_OK || perf.is_null() {
        note(format!(
            "GetPerformanceMonitoringServices rc=0x{rc:08X} null={}",
            perf.is_null()
        ));
        return None;
    }

    let mut gpu_list: *mut IADLXGPUList = std::ptr::null_mut();
    let rc = unsafe { ((*vtbl).get_gpus)(system, &mut gpu_list) };
    let mut gpus = Vec::new();
    if rc == ADLX_OK && !gpu_list.is_null() {
        let list_vtbl = unsafe { (*gpu_list).vtbl };
        let count = unsafe { ((*list_vtbl).size)(gpu_list) };
        unsafe {
            let slots = list_vtbl as *const usize;
            let mut dump = String::from("vtbl:");
            for i in 0..10 {
                dump.push_str(&format!(" {i}=0x{:X}", *slots.add(i)));
            }
            note(dump);
            note(format!(
                "size={count} begin={} end={} empty={}",
                ((*list_vtbl).begin)(gpu_list),
                ((*list_vtbl).end)(gpu_list),
                ((*list_vtbl).empty)(gpu_list)
            ));
        }
        // ADLX 1.1 (older driver) may not carry every IADLXList method the 2.0
        // SDK documents, which shifts `At`. Try the documented slot, then the
        // one before it, and keep whichever returns an item.
        type AtFn =
            unsafe extern "system" fn(*mut IADLXGPUList, u32, *mut *mut c_void) -> Result32;
        let slots = list_vtbl as *const usize;
        for i in 0..count {
            let mut item: *mut c_void = std::ptr::null_mut();
            let mut got = false;
            let mut rc_log = String::new();
            // `At_GPUList` (index 11 in IADLXGPUListVtbl, per ISystem.h) hands
            // back IADLXGPU directly. The base `At` (index 7) returns
            // IADLXInterface and answers ADLX_UNKNOWN_INTERFACE on both the 1.1
            // and 1.5 runtimes, so it is not used.
            for idx in [11usize] {
                let at: AtFn = unsafe { std::mem::transmute(*slots.add(idx)) };
                item = std::ptr::null_mut();
                let rc = unsafe { at(gpu_list, i, &mut item) };
                rc_log.push_str(&format!(
                    "[slot{idx} rc=0x{rc:08X} null={}]",
                    item.is_null()
                ));
                if rc == ADLX_OK && !item.is_null() {
                    got = true;
                    break;
                }
            }
            if !got {
                note(format!("At({i}) {rc_log}"));
                continue;
            }
            let gpu = item as *mut IADLXGpu;
            let gpu_vtbl = unsafe { (*gpu).vtbl };
            // ADLX uses the interface name as its IID, so the object is
            // validated through QueryInterface instead of trusting the cast.
            // The extra reference it returns is released immediately; the
            // element we already hold stays valid for this sample.
            {
                let mut probe_iface: *mut c_void = std::ptr::null_mut();
                let iid = wide("IADLXGPU");
                let qi =
                    unsafe { ((*gpu_vtbl).query_interface)(gpu, iid.as_ptr(), &mut probe_iface) };
                if qi != ADLX_OK || probe_iface.is_null() {
                    note(format!("QueryInterface(IADLXGPU) rc=0x{qi:08X}"));
                    continue;
                }
                let probe_gpu = probe_iface as *mut IADLXGpu;
                let release: unsafe extern "system" fn(*mut IADLXGpu) -> i32 =
                    unsafe { (*(*probe_gpu).vtbl).release };
                unsafe { release(probe_gpu) };
            }
            let mut name_ptr: *const i8 = std::ptr::null();
            let mut pnp_ptr: *const i8 = std::ptr::null();
            let _ = unsafe { ((*gpu_vtbl).name)(gpu, &mut name_ptr) };
            let _ = unsafe { ((*gpu_vtbl).pnp_string)(gpu, &mut pnp_ptr) };
            let name = unsafe { cstr(name_ptr) };
            let pnp = unsafe { cstr(pnp_ptr) };
            gpus.push((gpu, name, pnp));
        }
    }

    if gpus.is_empty() {
        note(format!(
            "GetGPUs rc=0x{rc:08X} list_null={} count={}",
            gpu_list.is_null(),
            if gpu_list.is_null() {
                0
            } else {
                unsafe { ((*(*gpu_list).vtbl).size)(gpu_list) }
            }
        ));
        return None;
    }

    Some(State {
        system,
        perf,
        gpus,
        terminate,
    })
}

fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    let cell = STATE.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().ok()?;
    if guard.is_none() {
        *guard = init_state();
    }
    guard.as_mut().map(f)
}

/// True when the driver library loaded and returned at least one GPU.
pub fn available() -> bool {
    with_state(|_| true).unwrap_or(false)
}

/// Sample every AMD GPU ADLX knows about.
pub fn sample_all() -> Vec<AdlxGpuSample> {
    with_state(|state| {
        let mut out = Vec::with_capacity(state.gpus.len());
        for (gpu, name, pnp) in &state.gpus {
            let mut sample = AdlxGpuSample {
                name: name.clone(),
                pnp_string: pnp.clone(),
                ..Default::default()
            };

            let perf_vtbl = unsafe { (*state.perf).vtbl };
            let mut metrics: *mut IADLXGpuMetrics = std::ptr::null_mut();
            let rc = unsafe { ((*perf_vtbl).get_current_gpu_metrics)(state.perf, *gpu, &mut metrics) };
            if rc == ADLX_OK && !metrics.is_null() {
                let vtbl = unsafe { (*metrics).vtbl };
                macro_rules! dbl {
                    ($field:ident) => {{
                        let mut v: f64 = 0.0;
                        if unsafe { ((*vtbl).$field)(metrics, &mut v) } == ADLX_OK && v.is_finite() && v > 0.0 {
                            Some(v as f32)
                        } else {
                            None
                        }
                    }};
                }
                macro_rules! int {
                    ($field:ident) => {{
                        let mut v: i32 = 0;
                        if unsafe { ((*vtbl).$field)(metrics, &mut v) } == ADLX_OK && v > 0 {
                            Some(v as u32)
                        } else {
                            None
                        }
                    }};
                }
                sample.edge_temp_c = dbl!(gpu_temperature);
                sample.junction_temp_c = dbl!(gpu_hotspot_temperature);
                sample.power_watts = dbl!(gpu_power);
                sample.board_power_watts = dbl!(gpu_total_board_power);
                sample.fan_rpm = int!(gpu_fan_speed);
                sample.sclk_mhz = int!(gpu_clock_speed);
                sample.mclk_mhz = int!(gpu_vram_clock_speed);
                sample.usage_percent = {
                    let mut v: f64 = 0.0;
                    if unsafe { ((*vtbl).gpu_usage)(metrics, &mut v) } == ADLX_OK {
                        Some(v.clamp(0.0, 100.0).round() as u8)
                    } else {
                        None
                    }
                };
            }
            out.push(sample);
        }
        out
    })
    .unwrap_or_default()
}

/// Release ADLX if it was initialised. Called on process exit paths only.
pub fn shutdown() {
    if let Some(cell) = STATE.get() {
        if let Ok(mut guard) = cell.lock() {
            if let Some(state) = guard.take() {
                unsafe { (state.terminate)() };
            }
        }
    }
}
