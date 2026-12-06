//! Safe Failover hooks & Level-1 Shift-key startup bypass.
//!
//! Ensures that if `rustmgr` panics or fails to initialize GPU rendering while registered
//! as the system Task Manager (via IFEO), the user is never stranded without a Task Manager:
//! crash diagnostics are written to disk and a configurable fallback callback (defaulting to
//! the native `taskmgr.exe` escape hatch) is invoked automatically.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::error;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LSHIFT, VK_MENU, VK_RSHIFT, VK_SHIFT,
};

use crate::error::Result;
use crate::ifeo::{
    EmergencyUnhookOutcome, emergency_unhook_ifeo_quiet, launch_native_taskmgr_escape_hatch,
};

/// Launches native Windows Task Manager (`%SystemRoot%\System32\Taskmgr.exe`) using the
/// IFEO-aware 3-tier escape hatch so genuine Task Manager ALWAYS launches cleanly whether
/// IFEO replacement is active or inactive, elevated or non-elevated.
pub fn launch_native_taskmgr() -> Result<()> {
    launch_native_taskmgr_escape_hatch()
}

/// Returns `true` if the emergency startup escape-hatch chord is held down:
/// - `Shift` alone (e.g. Shift+clicking the shortcut), OR
/// - `Ctrl+Alt+Shift` (explicitly bypassing even when invoked via hotkey).
///
/// Deliberately ignores `Ctrl+Shift` WITHOUT `Alt` so pressing Windows' standard
/// `Ctrl+Shift+Esc` Task Manager hotkey never false-triggers the Shift bypass!
#[must_use]
pub fn is_shift_held_at_startup() -> bool {
    // High bit (0x8000) indicates the key is currently pressed down.
    // SAFETY: `GetAsyncKeyState` has no memory-safety preconditions.
    unsafe {
        let shift = (GetAsyncKeyState(i32::from(VK_SHIFT)) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(i32::from(VK_LSHIFT)) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(i32::from(VK_RSHIFT)) as u16 & 0x8000) != 0;
        if !shift {
            return false;
        }
        let ctrl = (GetAsyncKeyState(i32::from(VK_CONTROL)) as u16 & 0x8000) != 0;
        let alt = (GetAsyncKeyState(i32::from(VK_MENU)) as u16 & 0x8000) != 0;
        !ctrl || alt
    }
}

/// Callback triggered to recover from a fatal crash or GPU-init error.
pub type FailoverCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// Configuration for automatic crash & GPU-init failover.
#[derive(Clone)]
pub struct FailoverConfig {
    /// Directory where `crash.log` diagnostics are persisted.
    pub log_dir: PathBuf,
    /// Whether to invoke `on_failover` automatically on panic or fatal GPU init error.
    pub auto_fallback_enabled: bool,
    /// Callback triggered to recover (typically launching native `taskmgr.exe`).
    pub on_failover: Option<FailoverCallback>,
}

impl std::fmt::Debug for FailoverConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FailoverConfig")
            .field("log_dir", &self.log_dir)
            .field("auto_fallback_enabled", &self.auto_fallback_enabled)
            .field("has_on_failover", &self.on_failover.is_some())
            .finish()
    }
}

impl Default for FailoverConfig {
    fn default() -> Self {
        let log_dir = default_crash_log_dir();
        Self {
            log_dir,
            auto_fallback_enabled: true,
            on_failover: None,
        }
    }
}

/// Returns `%LOCALAPPDATA%\rustmgr` (or temp dir fallback) for crash logs.
#[must_use]
pub fn default_crash_log_dir() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app_data).join("rustmgr")
    } else {
        std::env::temp_dir().join("rustmgr")
    }
}

/// Appends a timestamped failure record to `<log_dir>/crash.log`.
pub fn write_crash_log(log_dir: &Path, kind: &str, details: &str) -> std::io::Result<PathBuf> {
    fs::create_dir_all(log_dir)?;
    let log_path = log_dir.join("crash.log");
    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    writeln!(file, "=== [{epoch_secs}] rustmgr {kind} ===")?;
    writeln!(file, "{details}")?;
    writeln!(file)?;
    file.flush()?;
    Ok(log_path)
}

/// Installs a global panic hook that auto-unhooks IFEO (if active for this executable),
/// records crash diagnostics to `<log_dir>/crash.log`, and invokes the configured failover
/// callback if `auto_fallback_enabled` is `true`.
pub fn install_panic_failover_hook(config: FailoverConfig) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Always attempt panic-proof IFEO auto-unhook first so the user is never stranded
        // without Task Manager even if `auto_fallback_enabled` is `false`.
        let ifeo_unhook = emergency_unhook_ifeo_quiet();

        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        let backtrace = std::backtrace::Backtrace::force_capture();
        let details = format!(
            "location: {location}\nmessage: {payload}\nifeo_unhook: {ifeo_unhook}\nbacktrace:\n{backtrace}"
        );

        let _ = write_crash_log(&config.log_dir, "PANIC", &details);

        if config.auto_fallback_enabled
            && let Some(cb) = &config.on_failover
        {
            // Protect against double-panic inside fallback handler.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                cb(&format!("panic at {location}: {payload}"));
            }));
        }

        previous(info);
    }));
}

/// Outcome of handling a GPU/renderer initialization failure before UI startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuFailoverReport {
    pub log_path: Option<PathBuf>,
    pub fallback_invoked: bool,
    pub ifeo_unhook: EmergencyUnhookOutcome,
}

/// Auto-unhooks IFEO (best-effort if registered for this executable), records a GPU/renderer
/// initialization failure to `<log_dir>/crash.log`, and invokes the failover callback when
/// `auto_fallback_enabled` is `true`.
#[must_use]
pub fn handle_gpu_init_failure(config: &FailoverConfig, reason: &str) -> GpuFailoverReport {
    let ifeo_unhook = emergency_unhook_ifeo_quiet();
    error!(
        reason = reason,
        ifeo_unhook = %ifeo_unhook,
        "GPU/renderer initialization failed; triggering failover"
    );
    let details = format!("reason: {reason}\nifeo_unhook: {ifeo_unhook}");
    let log_path = write_crash_log(&config.log_dir, "GPU_INIT_FAILURE", &details).ok();
    let mut fallback_invoked = false;
    if config.auto_fallback_enabled
        && let Some(cb) = &config.on_failover
    {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cb(reason);
        }));
        fallback_invoked = true;
    }
    GpuFailoverReport {
        log_path,
        fallback_invoked,
        ifeo_unhook,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn gpu_failover_writes_log_and_invokes_callback() {
        let dir =
            std::env::temp_dir().join(format!("rustmgr_failover_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let triggered = Arc::new(AtomicBool::new(false));
        let triggered_clone = Arc::clone(&triggered);
        let cfg = FailoverConfig {
            log_dir: dir.clone(),
            auto_fallback_enabled: true,
            on_failover: Some(Arc::new(move |msg| {
                assert!(msg.contains("DXGI"));
                triggered_clone.store(true, Ordering::SeqCst);
            })),
        };

        let report = handle_gpu_init_failure(&cfg, "DXGI adapter creation failed");
        assert!(report.fallback_invoked);
        assert!(triggered.load(Ordering::SeqCst));
        assert_eq!(report.ifeo_unhook, EmergencyUnhookOutcome::NotHooked);
        let log_path = report.log_path.expect("crash.log must be written");
        let content = fs::read_to_string(&log_path).expect("crash.log must be readable");
        assert!(content.contains("GPU_INIT_FAILURE"));
        assert!(content.contains("DXGI adapter creation failed"));
        assert!(content.contains("ifeo_unhook: not_hooked"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emergency_unhook_is_safe_noop_when_not_hooked() {
        assert_eq!(
            crate::ifeo::emergency_unhook_ifeo_on_failure(),
            EmergencyUnhookOutcome::NotHooked
        );
    }

    #[test]
    fn shift_detection_does_not_panic() {
        let _ = is_shift_held_at_startup();
    }
}
