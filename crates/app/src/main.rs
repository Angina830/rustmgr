//! `rustmgr` desktop application entrypoint (GPUI + `gpui-component` frontend over `sys-core`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod assets;
mod components;
mod format;
mod i18n;
mod icons;
mod process_model;
mod theme;
mod views;

use std::time::Duration;

use gpui::{
    App, Application, Bounds, Focusable, TitlebarOptions, WindowBounds, WindowOptions, prelude::*,
    px, size,
};
use gpui_component::{Root, TitleBar};
use sys_core::failover::{
    FailoverConfig, default_crash_log_dir, handle_gpu_init_failure, install_panic_failover_hook,
    is_shift_held_at_startup, launch_native_taskmgr,
};
use sys_core::single_instance::{IpcCommand, SingleInstanceGuard, SingleInstanceOutcome};
use sys_core::win32::privilege::{enable_debug_privilege, is_elevated};

use crate::app::{LaunchOptions, RustMgrApp, bind_app_keys, window_title_for_elevation};
use crate::assets::{AppAssets, register_embedded_fonts};
use crate::theme::{AppPreferences, ThemePalette};

/// Maximum time an elevated relaunch waits for the departing non-elevated instance to release
/// its single-instance lock before falling back to activation forwarding.
const ELEVATED_HANDOFF_TIMEOUT: Duration = Duration::from_secs(5);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let launch =
        LaunchOptions::from_args(&args, std::env::var_os("RUSTMGR_ALLOW_MULTIPLE").is_some());

    // Emergency escape hatch: holding Shift at startup (or passing `--native-taskmgr`)
    // launches standard Windows Task Manager immediately.
    if launch.native_taskmgr || (!launch.no_shift_bypass && is_shift_held_at_startup()) {
        let _ = launch_native_taskmgr();
        return;
    }

    let failover_cfg = FailoverConfig {
        log_dir: default_crash_log_dir(),
        auto_fallback_enabled: false,
        on_failover: None,
    };
    install_panic_failover_hook(failover_cfg.clone());

    let elevated = is_elevated();
    if elevated {
        // Enable SeDebugPrivilege early so deep inspection, handles, threads, and process/service
        // control work immediately across protected/system targets.
        let _ = enable_debug_privilege();
    }

    let single_instance = if launch.allow_multiple {
        None
    } else {
        let outcome = if launch.elevated_handoff {
            SingleInstanceGuard::acquire_with_handoff(
                IpcCommand::Activate { args },
                ELEVATED_HANDOFF_TIMEOUT,
            )
        } else {
            SingleInstanceGuard::acquire_or_forward(IpcCommand::Activate { args })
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
    let initial_tab = launch.initial_tab;
    let allow_multiple = launch.allow_multiple;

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

            let bounds = Bounds::centered(None, size(px(1260.0), px(800.0)), cx);
            let mut titlebar: TitlebarOptions = TitleBar::title_bar_options();
            titlebar.title = Some(window_title_for_elevation(elevated, prefs.language).into());

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(900.0), px(560.0))),
                window_background: initial_palette.window_background,
                titlebar: Some(titlebar),
                focus: true,
                ..Default::default()
            };

            let open_result = cx.open_window(options, move |window, cx| {
                let app_view = cx.new(|cx| {
                    RustMgrApp::new(
                        prefs,
                        initial_tab,
                        single_instance,
                        elevated,
                        allow_multiple,
                        window,
                        cx,
                    )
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
                    let _ = handle_gpu_init_failure(&failover_cfg, &reason);
                    eprintln!("{reason}");
                    cx.quit();
                }
            }
        });
}
