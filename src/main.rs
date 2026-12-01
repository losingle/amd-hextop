//! `amd-hextop` — High-FPS Linux AMD GPU 3-Layer Concentric Hybrid Honeycomb TUI Monitor.

mod collector;
mod hex;
mod state;
mod ui;

use std::io::{self, BufWriter, Stdout};
use std::panic;
use std::time::{Duration, Instant};

use clap::Parser;
use crossterm::cursor::Show;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::collector::{CollectorHandle, CollectorMode};
use crate::state::{AppState, Granularity};

/// CLI arguments for `amd-hextop`.
#[derive(Parser, Debug)]
#[command(
    name = "amd-hextop",
    version,
    about = "Linux AMD GPU 3-Layer Concentric Hybrid Honeycomb TUI telemetry monitor"
)]
struct Cli {
    /// Run without AMD hardware using a realistic simulated 32 GiB / 64-CU GPU
    #[arg(long)]
    demo: bool,

    /// Number of simulated GPUs in `--demo` mode (1-4)
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(usize))]
    demo_gpus: usize,

    /// Number of simulated logical CPU threads in `--demo` mode (e.g. 32, 64, 128, 256)
    #[arg(long, default_value_t = 128, value_parser = clap::value_parser!(usize))]
    demo_cpu_threads: usize,

    /// Initial MiB per VRAM hex cell (64, 128, or 256)
    #[arg(long, default_value = "128", value_parser = parse_granularity)]
    granularity: Granularity,

    /// Target render FPS (default 30)
    #[arg(long, default_value_t = 30)]
    fps: u8,

    /// Print one telemetry sample for every adapter and exit (no TUI)
    #[arg(long)]
    probe: bool,
}

/// One-shot telemetry dump used to validate a backend on a real host.
fn print_probe() {
    #[cfg(target_os = "windows")]
    {
        println!("backend=windows");
        println!("adlx_available={}", collector::windows::adlx::available());
        let why = collector::windows::adlx::last_error();
        if !why.is_empty() {
            println!("adlx_last_error={why}");
        }
        for sample in collector::windows::adlx::sample_all() {
            println!(
                "adlx name={:?} pnp={:?} edge={:?} hotspot={:?} power={:?} board={:?} fan={:?} sclk={:?} mclk={:?} usage={:?}",
                sample.name, sample.pnp_string, sample.edge_temp_c, sample.junction_temp_c,
                sample.power_watts, sample.board_power_watts, sample.fan_rpm, sample.sclk_mhz,
                sample.mclk_mhz, sample.usage_percent
            );
        }
        {
            let mut cpu = collector::cpu_win::CpuCollector::discover();
            let _ = cpu.collect();
            std::thread::sleep(std::time::Duration::from_millis(300));
            let c = cpu.collect();
            println!(
                "cpu model={:?} cores={} threads={} busy={:.1}% sys={:.1}% iowait={:.1} freq={:?}GHz mem={}MiB/{}MiB temp={:?} power={:?}",
                c.model_name,
                c.physical_cores,
                c.logical_threads,
                c.total_busy_percent,
                c.sys_percent,
                c.iowait_percent,
                c.freq_ghz,
                c.mem_used_bytes / 1_048_576,
                c.mem_total_bytes / 1_048_576,
                c.temp_c,
                c.power_watts
            );
            let rows: Vec<String> = c
                .core_loads
                .iter()
                .enumerate()
                .map(|(i, l)| match l.sibling_pct {
                    Some(s) => format!("{i}:{:.0}/{:.0}", l.primary_pct, s),
                    None => format!("{i}:{:.0}", l.primary_pct),
                })
                .collect();
            println!("cpu cores={}", rows.join(" "));
        }
        for dev in collector::windows::discover_amd_gpus() {
            let tel = collector::windows::read_gpu_telemetry(&dev);
            println!(
                "gpu id={} model={:?} cu={} est={} total={}MiB used={}MiB busy={:?} edge={:?} hotspot={:?} power={:?} fan={:?} sclk={:?} mclk={:?}",
                dev.pci_slot, dev.model_name, dev.cu_count, dev.cu_estimated,
                tel.vram_total_bytes / 1_048_576, tel.vram_used_bytes / 1_048_576,
                tel.gpu_busy_percent, tel.edge_temp_c, tel.junction_temp_c, tel.power_watts,
                tel.fan_rpm, tel.sclk_mhz, tel.mclk_mhz
            );
            let procs = collector::windows::collect_processes_for_gpus(&[(dev.pci_slot.as_str(), tel.vram_used_bytes)]);
            if let Some(list) = procs.get(&dev.pci_slot) {
                for p in list.iter().take(8) {
                    println!("  pid={} name={:?} {}MiB system={}", p.pid, p.name, p.vram_bytes / 1_048_576, p.is_system);
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        println!("backend=linux");
        for dev in collector::sysfs::discover_amd_gpus() {
            let tel = collector::sysfs::read_gpu_telemetry(&dev);
            println!(
                "gpu model={:?} cu={} total={}MiB used={}MiB busy={:?} edge={:?} hotspot={:?} power={:?}",
                dev.model_name, dev.cu_count, tel.vram_total_bytes / 1_048_576,
                tel.vram_used_bytes / 1_048_576, tel.gpu_busy_percent, tel.edge_temp_c,
                tel.junction_temp_c, tel.power_watts
            );
        }
    }
}

fn parse_granularity(s: &str) -> Result<Granularity, String> {
    let val = s
        .parse::<u32>()
        .map_err(|_| format!("invalid granularity '{s}': expected 64, 128, or 256"))?;
    Granularity::from_mib(val)
        .ok_or_else(|| format!("unsupported granularity {val}: expected 64, 128, or 256"))
}

/// Restore terminal cleanly to normal mode (idempotent, safe in panic hook & Drop).
fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(stdout, LeaveAlternateScreen, Show);
}

/// RAII guard guaranteeing terminal state restoration on any exit path.
/// Uses a 64 KiB `BufWriter` so each frame flushes in a single `write()` syscall.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<BufWriter<Stdout>>>,
}

impl TerminalGuard {
    fn init() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err);
        }
        let writer = BufWriter::with_capacity(64 * 1024, stdout);
        let backend = CrosstermBackend::new(writer);
        let mut terminal = match Terminal::new(backend) {
            Ok(t) => t,
            Err(err) => {
                restore_terminal();
                return Err(err);
            }
        };
        terminal.hide_cursor()?;
        terminal.clear()?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = self.terminal.show_cursor();
        restore_terminal();
    }
}

fn install_panic_hook() {
    let prev_hook = panic::take_hook();
    panic::set_hook(Box::new(move |panic_info| {
        restore_terminal();
        prev_hook(panic_info);
    }));
}

fn main() -> io::Result<()> {
    let cli = Cli::parse();
    if cli.probe {
        print_probe();
        return Ok(());
    }
    install_panic_hook();

    let fps = cli.fps.clamp(1, 120);
    let frame_duration = Duration::from_secs_f64(1.0 / f64::from(fps));

    let mode = if cli.demo || cli.demo_gpus > 1 {
        CollectorMode::Demo {
            gpu_count: cli.demo_gpus.clamp(1, 4),
            cpu_threads: cli.demo_cpu_threads.clamp(4, 384),
        }
    } else {
        CollectorMode::Hardware
    };

    let collector = CollectorHandle::spawn(mode);
    let mut guard = TerminalGuard::init()?;
    let mut app = AppState::new(cli.granularity);

    let result = run_event_loop(&mut guard.terminal, &collector, &mut app, frame_duration);
    drop(guard);
    drop(collector);
    result
}

fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<BufWriter<Stdout>>>,
    collector: &CollectorHandle,
    app: &mut AppState,
    frame_duration: Duration,
) -> io::Result<()> {
    let mut last_tick = Instant::now();

    loop {
        let frame_start = Instant::now();
        let dt = frame_start.saturating_duration_since(last_tick);
        last_tick = frame_start;

        // Non-blocking read of latest collector snapshot (never blocks on sysfs/procfs).
        let snapshot = collector.latest();
        app.update(&snapshot, dt);

        terminal.draw(|frame| {
            ui::render(frame, &snapshot, app);
        })?;

        // Poll terminal input until the next frame boundary to stay < 1% CPU.
        loop {
            let elapsed = frame_start.elapsed();
            if elapsed >= frame_duration {
                break;
            }
            let wait = frame_duration.saturating_sub(elapsed);
            if !event::poll(wait)? {
                break;
            }
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    handle_key_event(key.code, key.modifiers, app, &snapshot);
                    if app.should_quit {
                        return Ok(());
                    }
                    break;
                }
                Event::Resize(_, _) => {
                    break;
                }
                _ => {}
            }
        }

        if app.should_quit {
            return Ok(());
        }
    }
}

fn handle_key_event(
    code: KeyCode,
    modifiers: KeyModifiers,
    app: &mut AppState,
    snapshot: &collector::SystemSnapshot,
) {
    let gpu_count = snapshot.gpus.len();
    let active_proc_count = snapshot
        .gpus
        .get(app.active_gpu)
        .map(|g| g.processes.len())
        .unwrap_or(0);

    match code {
        KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => {
            app.should_quit = true;
        }
        KeyCode::Char('q') | KeyCode::Char('Q') => {
            app.should_quit = true;
        }
        KeyCode::Char('g') | KeyCode::Char('G') => {
            app.cycle_granularity();
        }
        KeyCode::Char('v') | KeyCode::Char('V') => {
            app.toggle_render_mode();
        }
        KeyCode::Tab => {
            app.next_gpu(gpu_count);
        }
        KeyCode::Char('s') | KeyCode::Char('S') | KeyCode::Char('z') | KeyCode::Char('Z') => {
            app.toggle_single_focus(gpu_count);
        }
        KeyCode::Char('c') | KeyCode::Char('C') => {
            app.toggle_cpu_panel();
        }
        KeyCode::Char('m') | KeyCode::Char('M') => {
            app.cycle_theme();
        }
        KeyCode::Char('p') | KeyCode::Char('P') => {
            app.toggle_pause();
        }
        KeyCode::Down | KeyCode::Char('j') => {
            app.scroll_processes_down(active_proc_count);
        }
        KeyCode::Up | KeyCode::Char('k') => {
            app.scroll_processes_up();
        }
        _ => {}
    }
}
