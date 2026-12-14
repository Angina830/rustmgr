//! `rustmgr` desktop application entrypoint (GPUI + `gpui-component` frontend over `sys-core`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod assets;
mod components;
mod export;
mod format;
mod i18n;
mod icons;
mod process_model;
mod theme;
mod views;

use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Application, Bounds, Focusable, TitlebarOptions, WindowBounds, WindowOptions, point,
    prelude::*, px, size,
};
use gpui_component::{Root, TitleBar};
use sys_core::failover::{
    FailoverConfig, default_crash_log_dir, handle_gpu_init_failure, install_panic_failover_hook,
    is_shift_held_at_startup, launch_native_taskmgr,
};
use sys_core::ifeo::{disable_ifeo, enable_ifeo};
use sys_core::service_ipc::{
    helper_service_exe_path, install_and_start_service, start_service as start_helper_service,
    stop_service as stop_helper_service, uninstall_service as uninstall_helper_service,
};
use sys_core::single_instance::{IpcCommand, SingleInstanceGuard, SingleInstanceOutcome};
use sys_core::win32::privilege::{enable_debug_privilege, is_elevated};

use crate::app::{
    ActiveTab, AppLaunchContext, EarlyStartupHandles, HeadlessCommand, LaunchOptions, RustMgrApp,
    bind_app_keys, window_title_for_elevation,
};
use crate::assets::{AppAssets, register_embedded_fonts};
use crate::i18n::{Language, tr};
use crate::theme::{AppPreferences, ThemePalette, clamp_window_geometry};

/// Maximum time an elevated relaunch waits for the departing non-elevated instance to release
/// its single-instance lock before falling back to activation forwarding.
const ELEVATED_HANDOFF_TIMEOUT: Duration = Duration::from_secs(5);

const MB_OK: u32 = 0x0000_0000;
const MB_ICONWARNING: u32 = 0x0000_0030;
const MB_SETFOREGROUND: u32 = 0x0001_0000;

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, u_type: u32) -> i32;
}

/// Returns `true` when an error or panic message indicates a GPU, DirectX, DXGI, D3D,
/// swap-chain, or display-driver failure (Safe Mode, driver crash/TDR, missing adapter).
#[must_use]
fn is_gpu_related_failure(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    const PATTERNS: [&str; 13] = [
        "directx",
        "dxgi",
        "d3d11",
        "d3d12",
        "direct2d",
        "direct3d",
        "device removed",
        "device hung",
        "device reset",
        "swap chain",
        "swapchain",
        "wgpu",
        "gpu",
    ];
    PATTERNS.iter().any(|pat| lower.contains(pat))
}

/// Formats the localized zero-GPU warning dialog text shown if DirectX / GPUI window
/// initialization fails at startup.
#[must_use]
fn format_gpu_failover_dialog_message(lang: Language, log_path: Option<&Path>) -> (String, String) {
    let s = tr(lang);
    let fallback_log = default_crash_log_dir().join("crash.log");
    let resolved = log_path.unwrap_or(fallback_log.as_path());
    let body = format!(
        "{}\n\n{}\n{}",
        s.gpu_failover_body,
        s.gpu_failover_log_label,
        resolved.display()
    );
    (s.gpu_failover_title.to_string(), body)
}

/// Displays a zero-GPU pure Win32 GDI/User32 `MessageBoxW` warning (safe even when DirectX /
/// Direct2D / GPU drivers are unavailable or in Windows Safe Mode).
fn show_gpu_failover_message_box(lang: Language, log_path: Option<&Path>) {
    let (title, body) = format_gpu_failover_dialog_message(lang, log_path);
    let mut wide_title: Vec<u16> = title.encode_utf16().collect();
    wide_title.push(0);
    let mut wide_body: Vec<u16> = body.encode_utf16().collect();
    wide_body.push(0);
    // SAFETY: Both pointers are valid NUL-terminated UTF-16 slices alive for the duration of the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide_body.as_ptr(),
            wide_title.as_ptr(),
            MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
        );
    }
}

/// Executes a headless elevated CLI trampoline command (`--enable-ifeo`, `--disable-ifeo`,
/// `--install-service`, `--start-service`, `--stop-service`, `--uninstall-service`) without
/// acquiring the single-instance mutex or starting GPUI. Returns process exit code (`0` = ok).
fn run_headless_command(cmd: HeadlessCommand) -> i32 {
    let result: sys_core::Result<()> = match cmd {
        HeadlessCommand::EnableIfeo => std::env::current_exe()
            .map_err(sys_core::SysError::from)
            .and_then(|exe| enable_ifeo(&exe)),
        HeadlessCommand::DisableIfeo { force } => {
            if force {
                disable_ifeo(None).map(|_| ())
            } else {
                std::env::current_exe()
                    .map_err(sys_core::SysError::from)
                    .and_then(|exe| disable_ifeo(Some(&exe)).map(|_| ()))
            }
        }
        HeadlessCommand::InstallService => std::env::current_exe()
            .map_err(sys_core::SysError::from)
            .and_then(|exe| {
                let svc_exe =
                    helper_service_exe_path(&exe).ok_or_else(|| sys_core::SysError::NotFound {
                        context: "unable to resolve sibling rustmgr-svc.exe directory".to_string(),
                    })?;
                install_and_start_service(&svc_exe)
            }),
        HeadlessCommand::StartService => start_helper_service(),
        HeadlessCommand::StopService => stop_helper_service(),
        HeadlessCommand::UninstallService => uninstall_helper_service(),
    };

    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("rustmgr headless command {cmd:?} failed: {err}");
            1
        }
    }
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let launch = LaunchOptions::from_args(
        &raw_args,
        std::env::var_os("RUSTMGR_ALLOW_MULTIPLE").is_some(),
    );

    // Headless elevated CLI trampolines run BEFORE single-instance mutex acquisition and
    // before Shift-bypass / GPUI initialization so Settings actions never spawn a second window.
    if let Some(cmd) = launch.headless {
        let code = run_headless_command(cmd);
        std::process::exit(code);
    }

    // Emergency escape hatch: passing `--native-taskmgr` OR holding Shift (or Ctrl+Alt+Shift)
    // at startup invokes the 3-tier Native Task Manager Escape Hatch and exits without GPUI.
    // (`Ctrl+Shift+Esc` without Alt does NOT false-trigger `is_shift_held_at_startup()`.)
    if launch.native_taskmgr || (!launch.no_shift_bypass && is_shift_held_at_startup()) {
        if let Err(err) = launch_native_taskmgr() {
            eprintln!("rustmgr: failed to launch native Task Manager: {err}");
            std::process::exit(1);
        }
        return;
    }

    // Panic & GPU-init failover always attempt emergency IFEO auto-unhook first (inside
    // `sys_core::failover`). Automatically launch native Windows Task Manager whenever
    // launched via IFEO (`--ifeo-launched`) OR when a GPU/DirectX/driver failure occurs so
    // the user is never stranded (panic hook stays strictly non-blocking — no MessageBox here).
    let ifeo_launched = launch.ifeo_launched;
    let failover_cfg = FailoverConfig {
        log_dir: default_crash_log_dir(),
        auto_fallback_enabled: true,
        on_failover: Some(Arc::new(move |reason| {
            if ifeo_launched || is_gpu_related_failure(reason) {
                let _ = launch_native_taskmgr();
            }
        })),
    };
    install_panic_failover_hook(failover_cfg.clone());

    let elevated = is_elevated();
    if elevated {
        // Enable SeDebugPrivilege early so deep inspection, handles, threads, and process/service
        // control work immediately across protected/system targets.
        let _ = enable_debug_privilege();
    }

    let forward_args = launch.cleaned_args;
    let single_instance = if launch.allow_multiple {
        None
    } else {
        let outcome = if launch.elevated_handoff {
            SingleInstanceGuard::acquire_with_handoff(
                IpcCommand::Activate { args: forward_args },
                ELEVATED_HANDOFF_TIMEOUT,
            )
        } else {
            SingleInstanceGuard::acquire_or_forward(IpcCommand::Activate { args: forward_args })
        };
        match outcome {
            Ok(SingleInstanceOutcome::Primary(guard)) => Some(guard),
            Ok(SingleInstanceOutcome::ForwardedToExisting) => return,
            Err(err) => {
                tracing::warn!(error = %err, "single-instance lock failed; continuing standalone");
                None
            }
        }
    };

    let prefs = AppPreferences::load();
    let initial_palette = ThemePalette::for_theme(prefs.theme);
    let initial_tab = if !launch.explicit_tab && prefs.remember_window_geometry {
        prefs
            .last_tab_slug
            .as_deref()
            .and_then(ActiveTab::from_slug)
            .unwrap_or(launch.initial_tab)
    } else {
        launch.initial_tab
    };
    let allow_multiple = launch.allow_multiple;

    // Kick off non-blocking background telemetry collection + metadata resolution + IFEO/service
    // probe + COM/DirectWrite warmup BEFORE `Application::new()` so they run concurrently
    // with DirectX/DirectWrite initialization.
    let early = EarlyStartupHandles::spawn(prefs.poll_interval_ms);

    Application::new()
        .with_assets(AppAssets)
        .run(move |cx: &mut App| {
            register_embedded_fonts(cx);
            gpui_component::init(cx);
            initial_palette.apply_to_gpui_theme(cx);
            bind_app_keys(cx);

            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let lang = prefs.language;
            let window_bounds = if prefs.remember_window_geometry
                && let Some(saved) = prefs.window_geometry
            {
                let displays: Vec<(f32, f32, f32, f32)> = cx
                    .displays()
                    .into_iter()
                    .map(|d| {
                        let b = d.bounds();
                        (
                            f32::from(b.origin.x),
                            f32::from(b.origin.y),
                            f32::from(b.size.width),
                            f32::from(b.size.height),
                        )
                    })
                    .collect();
                let clamped = clamp_window_geometry(saved, &displays);
                let bounds = Bounds::new(
                    point(px(clamped.x), px(clamped.y)),
                    size(px(clamped.width), px(clamped.height)),
                );
                if clamped.maximized {
                    WindowBounds::Maximized(bounds)
                } else {
                    WindowBounds::Windowed(bounds)
                }
            } else {
                WindowBounds::Windowed(Bounds::centered(None, size(px(1260.0), px(800.0)), cx))
            };
            let mut titlebar: TitlebarOptions = TitleBar::title_bar_options();
            titlebar.title = Some(window_title_for_elevation(elevated, lang).into());

            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                // Fits comfortably down to 1080p @ 200% DPI (960x540 logical / ~492px work area).
                window_min_size: Some(size(px(860.0), px(460.0))),
                window_background: initial_palette.window_background,
                titlebar: Some(titlebar),
                focus: true,
                ..Default::default()
            };

            let open_result = cx.open_window(options, move |window, cx| {
                let app_view = cx.new(|cx| {
                    RustMgrApp::new(
                        AppLaunchContext {
                            prefs,
                            initial_tab,
                            single_instance,
                            is_elevated: elevated,
                            allow_multiple,
                            early,
                        },
                        window,
                        cx,
                    )
                });
                let app_for_close = app_view.clone();
                window.on_window_should_close(cx, move |window, cx| {
                    app_for_close.update(cx, |app, _cx| {
                        app.save_session_state(window);
                    });
                    true
                });
                let focus_handle = app_view.read(cx).focus_handle(cx);
                window.focus(&focus_handle);
                cx.new(|cx| Root::new(app_view, window, cx))
            });

            match open_result {
                Ok(_) => {
                    cx.activate(true);
                }
                Err(err) => {
                    let reason = format!("GPUI window/DirectX initialization failed: {err:#}");
                    let report = handle_gpu_init_failure(&failover_cfg, &reason);
                    // ALWAYS launch native Task Manager on DirectX/GPU window init failure
                    // regardless of whether launched directly or via IFEO.
                    if !report.fallback_invoked {
                        let _ = launch_native_taskmgr();
                    }
                    eprintln!("{reason}");
                    // Display zero-GPU pure Win32 GDI/User32 warning AFTER launching taskmgr.exe
                    // so GUI-subsystem users never experience a silent exit.
                    show_gpu_failover_message_box(lang, report.log_path.as_deref());
                    cx.quit();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn gpu_related_failure_detector_matches_directx_and_driver_errors() {
        assert!(is_gpu_related_failure(
            "GPUI window/DirectX initialization failed"
        ));
        assert!(is_gpu_related_failure("DXGI_ERROR_DEVICE_REMOVED"));
        assert!(is_gpu_related_failure("D3D11CreateDevice failed"));
        assert!(is_gpu_related_failure("Direct2D render target lost"));
        assert!(is_gpu_related_failure("swap chain creation error"));
        assert!(is_gpu_related_failure("wgpu adapter not found"));
        assert!(is_gpu_related_failure("GPU device hung during present"));

        assert!(!is_gpu_related_failure("index out of bounds: len is 0"));
        assert!(!is_gpu_related_failure("invalid UTF-8 sequence"));
        assert!(!is_gpu_related_failure(""));
    }

    #[test]
    fn gpu_failover_dialog_message_formats_localized_en_and_ru_with_log_path() {
        let log = PathBuf::from(r"C:\Users\Alice\AppData\Local\rustmgr\crash.log");
        let (title_en, body_en) = format_gpu_failover_dialog_message(Language::En, Some(&log));
        assert!(title_en.contains("GPU"));
        assert!(body_en.contains("Windows Task Manager"));
        assert!(body_en.contains(r"crash.log"));

        let (title_ru, body_ru) = format_gpu_failover_dialog_message(Language::Ru, Some(&log));
        assert!(title_ru.contains("GPU"));
        assert!(body_ru.contains("Диспетчер задач Windows"));
        assert!(body_ru.contains(r"crash.log"));
    }
}
