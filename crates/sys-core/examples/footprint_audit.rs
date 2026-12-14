//! Reproducible memory, thread, and kernel handle footprint diagnostic for `rustmgr.exe`.
//!
//! Run with:
//! ```powershell
//! cargo run --release -p sys-core --example footprint_audit
//! cargo run --release -p sys-core --example footprint_audit -- --exe target\release\rustmgr.exe
//! cargo run --release -p sys-core --example footprint_audit -- --pid 12345
//! ```

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode};
use std::ptr::null_mut;
use std::thread;
use std::time::Duration;

use sys_core::inspector::count_process_handles_by_type;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    GetProcessHandleCount, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    SW_MINIMIZE, ShowWindow,
};
use windows_sys::core::BOOL;

const WARMUP_DELAY: Duration = Duration::from_secs(5);
const MINIMIZE_SETTLE_DELAY: Duration = Duration::from_millis(1500);
const TOP_HANDLE_TYPES_LIMIT: usize = 15;
const BYTES_PER_MIB: f64 = 1024.0 * 1024.0;

struct RawHandleGuard(HANDLE);

impl Drop for RawHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an open Win32 kernel handle owned by this guard.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// RAII guard that guarantees ONLY the child process spawned by this audit is terminated
/// on scope exit, error, or panic.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn spawn(exe: &Path, args: &[&str]) -> Result<Self, String> {
        let child = Command::new(exe)
            .args(args)
            .spawn()
            .map_err(|err| format!("failed to spawn '{}': {err}", exe.display()))?;
        Ok(Self { child: Some(child) })
    }

    fn pid(&self) -> u32 {
        self.child
            .as_ref()
            .expect("ChildGuard queried after termination")
            .id()
    }

    fn ensure_alive(&mut self) -> Result<(), String> {
        let Some(child) = self.child.as_mut() else {
            return Err("spawned child already terminated".to_string());
        };
        match child.try_wait() {
            Ok(Some(status)) => Err(format!(
                "child PID {} exited prematurely with {status}",
                child.id()
            )),
            Ok(None) => Ok(()),
            Err(err) => Err(format!("failed to poll child PID {}: {err}", child.id())),
        }
    }

    fn terminate(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

struct FootprintSample {
    scenario: String,
    ws_mb: f64,
    private_mb: f64,
    threads: usize,
    handles: u32,
    top_handle_types: Vec<(String, usize)>,
}

enum Mode {
    Spawn { exe: PathBuf },
    AttachPid { pid: u32 },
    Help,
}

fn default_exe_path() -> PathBuf {
    let cwd_rel = PathBuf::from("target").join("release").join("rustmgr.exe");
    if cwd_rel.is_file() {
        return cwd_rel;
    }
    let workspace_rel = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join("rustmgr.exe");
    if workspace_rel.is_file() {
        return workspace_rel.canonicalize().unwrap_or(workspace_rel);
    }
    cwd_rel
}

fn parse_args() -> Result<Mode, String> {
    let mut exe: Option<PathBuf> = None;
    let mut pid: Option<u32> = None;
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Mode::Help);
        } else if arg == "--exe" {
            let val = args
                .next()
                .ok_or_else(|| "--exe requires a path argument".to_string())?;
            exe = Some(PathBuf::from(val));
        } else if let Some(val) = arg.strip_prefix("--exe=") {
            if val.is_empty() {
                return Err("--exe= requires a non-empty path".to_string());
            }
            exe = Some(PathBuf::from(val));
        } else if arg == "--pid" {
            let val = args
                .next()
                .ok_or_else(|| "--pid requires a numeric PID".to_string())?;
            let parsed = val
                .parse::<u32>()
                .map_err(|_| format!("invalid --pid value '{val}'"))?;
            pid = Some(parsed);
        } else if let Some(val) = arg.strip_prefix("--pid=") {
            let parsed = val
                .parse::<u32>()
                .map_err(|_| format!("invalid --pid value '{val}'"))?;
            pid = Some(parsed);
        } else {
            return Err(format!("unknown argument '{arg}' (use --help for usage)"));
        }
    }

    if let Some(pid) = pid {
        if pid == 0 {
            return Err("--pid must be greater than 0".to_string());
        }
        return Ok(Mode::AttachPid { pid });
    }

    Ok(Mode::Spawn {
        exe: exe.unwrap_or_else(default_exe_path),
    })
}

fn print_usage() {
    println!(
        "Usage:\n  footprint_audit [--exe <path>]\n  footprint_audit --pid <pid>\n\nOptions:\n  --exe <path>  Path to rustmgr.exe (default: target/release/rustmgr.exe)\n  --pid <pid>   Inspect an existing running PID once without spawning/killing anything\n  -h, --help    Show this help message"
    );
}

fn count_process_threads(pid: u32) -> Result<usize, String> {
    // SAFETY: `CreateToolhelp32Snapshot` with `TH32CS_SNAPTHREAD` requires no target handle.
    let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if raw_snap == INVALID_HANDLE_VALUE || raw_snap.is_null() {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD) failed (Win32 {err})"
        ));
    }
    let _snap = RawHandleGuard(raw_snap);

    // SAFETY: `THREADENTRY32` is plain-old-data with `dwSize` initialized before use.
    let mut entry: THREADENTRY32 = unsafe { zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;

    let mut count = 0usize;
    // SAFETY: `raw_snap` is a valid snapshot handle and `entry.dwSize` is initialized.
    if unsafe { Thread32First(raw_snap, &mut entry) } != 0 {
        loop {
            if entry.th32OwnerProcessID == pid {
                count += 1;
            }
            // SAFETY: Continuing iteration over the valid thread snapshot.
            if unsafe { Thread32Next(raw_snap, &mut entry) } == 0 {
                break;
            }
        }
    }

    Ok(count)
}

fn sample_process(pid: u32, scenario: &str) -> Result<FootprintSample, String> {
    // SAFETY: Standard Win32 `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION`.
    let raw_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw_proc.is_null() {
        let err = unsafe { GetLastError() };
        return Err(format!("OpenProcess(pid={pid}) failed (Win32 {err})"));
    }
    let _proc = RawHandleGuard(raw_proc);

    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` is plain-old-data with `cb` initialized below.
    let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { zeroed() };
    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: `raw_proc` is a valid process handle and `pmc` points to writable `PROCESS_MEMORY_COUNTERS_EX`.
    let mem_ok = unsafe {
        K32GetProcessMemoryInfo(
            raw_proc,
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            pmc.cb,
        )
    };
    if mem_ok == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "K32GetProcessMemoryInfo(pid={pid}) failed (Win32 {err})"
        ));
    }

    let mut handles = 0u32;
    // SAFETY: `raw_proc` is a valid process handle and `handles` is writable.
    if unsafe { GetProcessHandleCount(raw_proc, &mut handles) } == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "GetProcessHandleCount(pid={pid}) failed (Win32 {err})"
        ));
    }

    let threads = count_process_threads(pid)?;
    let mut handle_types = count_process_handles_by_type(pid)
        .map_err(|err| format!("count_process_handles_by_type(pid={pid}) failed: {err}"))?;
    handle_types.truncate(TOP_HANDLE_TYPES_LIMIT);

    Ok(FootprintSample {
        scenario: scenario.to_string(),
        ws_mb: pmc.WorkingSetSize as f64 / BYTES_PER_MIB,
        private_mb: pmc.PrivateUsage as f64 / BYTES_PER_MIB,
        threads,
        handles,
        top_handle_types: handle_types,
    })
}

fn find_main_visible_window(pid: u32) -> Option<HWND> {
    struct FindWindowCtx {
        pid: u32,
        primary: HWND,
        fallback: HWND,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `FindWindowCtx` alive for the duration of `EnumWindows`.
        let ctx = unsafe { &mut *(lparam as *mut FindWindowCtx) };
        let mut win_pid = 0u32;
        // SAFETY: `hwnd` is supplied by `EnumWindows`.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut win_pid);
        }
        if win_pid != ctx.pid {
            return 1;
        }
        // SAFETY: Non-blocking visibility check on `hwnd`.
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: `rect` is valid writable storage.
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            return 1;
        }
        // SAFETY: Non-blocking owner lookup on `hwnd`.
        let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
        if owner.is_null() {
            ctx.primary = hwnd;
            return 0;
        }
        if ctx.fallback.is_null() {
            ctx.fallback = hwnd;
        }
        1
    }

    let mut ctx = FindWindowCtx {
        pid,
        primary: null_mut(),
        fallback: null_mut(),
    };
    // SAFETY: Callback mutates `ctx` synchronously on this thread during `EnumWindows`.
    unsafe {
        EnumWindows(Some(enum_cb), (&mut ctx as *mut FindWindowCtx) as LPARAM);
    }

    if !ctx.primary.is_null() {
        Some(ctx.primary)
    } else if !ctx.fallback.is_null() {
        Some(ctx.fallback)
    } else {
        None
    }
}

fn run_spawn_audit(exe: &Path) -> Result<Vec<FootprintSample>, String> {
    if !exe.is_file() {
        return Err(format!(
            "executable not found at '{}' (build with `cargo build --release -p rustmgr` or pass --exe <path>)",
            exe.display()
        ));
    }

    let mut samples = Vec::with_capacity(3);

    // Scenario 1: Processes tab (default startup).
    {
        let mut child = ChildGuard::spawn(exe, &["--allow-multiple"])?;
        thread::sleep(WARMUP_DELAY);
        child.ensure_alive()?;
        samples.push(sample_process(child.pid(), "processes")?);
        child.terminate();
    }

    // Scenario 2: Performance tab, kept alive into Scenario 3 (minimized).
    {
        let mut child = ChildGuard::spawn(exe, &["--allow-multiple", "--tab=performance"])?;
        thread::sleep(WARMUP_DELAY);
        child.ensure_alive()?;
        let pid = child.pid();
        samples.push(sample_process(pid, "performance")?);

        // Scenario 3: Minimize the active window and settle for 1.5 s.
        let hwnd = find_main_visible_window(pid)
            .ok_or_else(|| format!("no visible top-level window found for PID {pid}"))?;
        // SAFETY: `hwnd` is a valid visible top-level window belonging to `pid`.
        unsafe {
            ShowWindow(hwnd, SW_MINIMIZE);
        }
        thread::sleep(MINIMIZE_SETTLE_DELAY);
        child.ensure_alive()?;
        samples.push(sample_process(pid, "minimized")?);
        child.terminate();
    }

    Ok(samples)
}

fn print_report(samples: &[FootprintSample]) {
    println!("| Scenario | WS (MB) | Private (MB) | Threads | Handles |");
    println!("| --- | ---: | ---: | ---: | ---: |");
    for s in samples {
        println!(
            "| {} | {:.2} | {:.2} | {} | {} |",
            s.scenario, s.ws_mb, s.private_mb, s.threads, s.handles
        );
    }

    for s in samples {
        println!();
        println!("### Top 15 Handle Types: `{}`", s.scenario);
        println!();
        println!("| # | Type | Count |");
        println!("| ---: | --- | ---: |");
        for (idx, (ty, count)) in s.top_handle_types.iter().enumerate() {
            println!("| {} | {} | {} |", idx + 1, ty, count);
        }
    }
}

fn run() -> Result<(), String> {
    match parse_args()? {
        Mode::Help => {
            print_usage();
            Ok(())
        }
        Mode::AttachPid { pid } => {
            let label = format!("pid:{pid}");
            let sample = sample_process(pid, &label)?;
            print_report(&[sample]);
            Ok(())
        }
        Mode::Spawn { exe } => {
            let samples = run_spawn_audit(&exe)?;
            print_report(&samples);
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    if let Err(err) = run() {
        eprintln!("footprint_audit error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
