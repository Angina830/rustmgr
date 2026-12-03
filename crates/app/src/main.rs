//! `rustmgr` desktop application entrypoint (GPUI frontend over `sys-core`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod components;
mod format;
mod icons;
mod process_model;
mod theme;
mod views;

use gpui::{
    App, Application, Bounds, Focusable, TitlebarOptions, WindowBounds, WindowOptions, prelude::*,
    px, size,
};
use sys_core::failover::{
    FailoverConfig, default_crash_log_dir, handle_gpu_init_failure, install_panic_failover_hook,
};
use sys_core::single_instance::{IpcCommand, SingleInstanceGuard, SingleInstanceOutcome};

use crate::app::{ActiveTab, RustMgrApp, bind_app_keys};
use crate::theme::{AppPreferences, ThemePalette};

fn main() {
    let failover_cfg = FailoverConfig {
        log_dir: default_crash_log_dir(),
        // Phase 4 IFEO escape hatch is not wired yet; always persist crash logs safely.
        auto_fallback_enabled: false,
        on_failover: None,
    };
    install_panic_failover_hook(failover_cfg.clone());

    let args: Vec<String> = std::env::args().skip(1).collect();
    let initial_tab = if args.iter().any(|a| a.contains("performance")) {
        ActiveTab::Performance
    } else {
        ActiveTab::Processes
    };
    let allow_multiple = args.iter().any(|a| a == "--allow-multiple")
        || std::env::var_os("RUSTMGR_ALLOW_MULTIPLE").is_some();

    let single_instance = if allow_multiple {
        None
    } else {
        match SingleInstanceGuard::acquire_or_forward(IpcCommand::Activate { args }) {
            Ok(SingleInstanceOutcome::Primary(guard)) => Some(guard),
            Ok(SingleInstanceOutcome::ForwardedToExisting) => {
                // Existing primary window received our Activate command; exit cleanly.
                return;
            }
            Err(err) => {
                tracing::warn!(error = %err, "single-instance lock failed; continuing standalone");
                None
            }
        }
    };

    let prefs = AppPreferences::load();
    let initial_palette = ThemePalette::for_theme(prefs.theme);

    Application::new().run(move |cx: &mut App| {
        bind_app_keys(cx);

        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1260.0), px(820.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(920.0), px(580.0))),
            window_background: initial_palette.window_background,
            titlebar: Some(TitlebarOptions {
                title: Some("rustmgr".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            focus: true,
            ..Default::default()
        };

        let open_result = cx.open_window(options, move |window, cx| {
            cx.new(|cx| RustMgrApp::new(prefs, initial_tab, single_instance, window, cx))
        });

        match open_result {
            Ok(window_handle) => {
                let _ = window_handle.update(cx, |view, window, cx| {
                    window.focus(&view.focus_handle(cx));
                });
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
