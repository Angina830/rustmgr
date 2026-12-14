use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, Window, prelude::*};
use sys_core::failover::launch_native_taskmgr;
use sys_core::ifeo::{IfeoStatus, disable_ifeo, enable_ifeo, query_ifeo_status};
use sys_core::service_ipc::{
    self, ServiceClient, ServiceInfo as HelperServiceInfo, ServiceState as HelperServiceState,
};
use sys_core::win32::privilege::{ElevationOutcome, relaunch_current_exe_elevated};

use crate::i18n::tr;

use super::*;

impl RustMgrApp {
    pub(crate) fn action_launch_native_taskmgr(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ok_msg = tr(self.prefs.language).notif_native_taskmgr_opened;
        self.run_process_action(
            "taskmgr.exe".to_string(),
            move || {
                launch_native_taskmgr()
                    .map(|()| ok_msg.to_string())
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    /// Prompts for UAC elevation off the UI thread and hands off the single-instance lock
    /// cleanly to the newly spawned elevated `rustmgr` instance.
    ///
    /// If the user cancels UAC (`ERROR_CANCELLED`) or the launch fails, the current non-elevated
    /// window and its `SingleInstanceGuard` stay completely intact.
    pub(crate) fn action_restart_as_admin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_elevated {
            let msg = tr(self.prefs.language).notif_uac_already_elevated;
            self.notify_subtle_info(msg, window, cx);
            return;
        }
        if self.elevation_in_progress {
            return;
        }

        self.elevation_in_progress = true;
        self.prefs.save();
        cx.notify();

        let launch_args = build_elevation_relaunch_args(self.active_tab, self.allow_multiple);
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { relaunch_current_exe_elevated(&launch_args) })
                .await;

            match outcome {
                Ok(ElevationOutcome::Launched) => {
                    // Release our SingleInstanceGuard off-UI BEFORE quitting so the elevated
                    // replacement waiting in `acquire_with_handoff` claims primary ownership cleanly.
                    let guard_to_drop = this
                        .update(cx, |app, _| app.single_instance.take())
                        .ok()
                        .flatten();
                    if let Some(guard) = guard_to_drop {
                        cx.background_executor()
                            .spawn(async move {
                                drop(guard);
                            })
                            .await;
                    }

                    let _ = cx.update_window(window_handle, |_, window, _| {
                        window.remove_window();
                    });
                    let _ = cx.update(|cx| cx.quit());
                }
                Ok(ElevationOutcome::Cancelled) => {
                    let _ = cx.update_window(window_handle, |_, window, cx| {
                        let _ = this.update(cx, |app, cx| {
                            app.elevation_in_progress = false;
                            let msg = tr(app.prefs.language).notif_uac_cancelled;
                            app.notify_subtle_info(msg, window, cx);
                            cx.notify();
                        });
                    });
                }
                Ok(ElevationOutcome::AlreadyElevated) => {
                    let _ = cx.update_window(window_handle, |_, window, cx| {
                        let _ = this.update(cx, |app, cx| {
                            app.elevation_in_progress = false;
                            app.is_elevated = true;
                            window.set_window_title(&window_title_for_elevation(
                                true,
                                app.prefs.language,
                            ));
                            let msg = tr(app.prefs.language).notif_uac_already_elevated;
                            app.notify_subtle_info(msg, window, cx);
                            cx.notify();
                        });
                    });
                }
                Err(err) => {
                    let err_str = err.to_string();
                    let _ = cx.update_window(window_handle, |_, window, cx| {
                        let _ = this.update(cx, |app, cx| {
                            app.elevation_in_progress = false;
                            let prefix = tr(app.prefs.language).notif_uac_failed;
                            app.notify_error(format!("{prefix}: {err_str}"), window, cx);
                            cx.notify();
                        });
                    });
                }
            }
        })
        .detach();
    }

    // --- Phase 4: System Integration (IFEO Replacement & Optional Helper Service) ---

    /// Applies a fresh off-UI System Integration status snapshot and re-loads any
    /// `AccessDenied` inspector overview cards automatically when the helper service connects.
    pub(super) fn apply_system_integration_snapshot(
        &mut self,
        snap: SystemIntegrationSnapshot,
        cx: &mut Context<Self>,
    ) {
        let became_connected = !self.service_connected && snap.service_connected;
        self.ifeo_status = Some(snap.ifeo);
        self.helper_service_info = Some(snap.service_info);
        self.service_connected = snap.service_connected;

        if became_connected
            && self.prefs.show_process_inspector
            && let Some(sel) = self.selected_process
            && (matches!(self.inspector.peb, LoadState::AccessDenied)
                || matches!(self.inspector.token, LoadState::AccessDenied))
        {
            self.load_inspector_overview(sel.pid, cx);
        }
    }

    /// Queries IFEO registry status, `rustmgr-svc` SCM/binary status, and Named Pipe
    /// connectivity off the UI thread, discarding stale overlapping probes.
    pub(crate) fn refresh_system_integration_status(&mut self, cx: &mut Context<Self>) {
        self.system_integration_gen = self.system_integration_gen.wrapping_add(1);
        let req_gen = self.system_integration_gen;
        cx.spawn(async move |this, cx| {
            let snap = cx
                .background_executor()
                .spawn(async move { query_system_integration_snapshot() })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.system_integration_gen != req_gen {
                    return;
                }
                app.apply_system_integration_snapshot(snap, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Jumps straight to `Settings -> System` and refreshes IFEO/service status.
    pub(crate) fn open_system_integration_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_category = SettingsCategory::System;
        if self.active_tab == ActiveTab::Settings {
            self.refresh_system_integration_status(cx);
            cx.notify();
        } else {
            self.set_active_tab(ActiveTab::Settings, cx);
        }
    }

    /// Enables reversible IFEO Task Manager replacement (`HKLM\...\taskmgr.exe\Debugger`).
    ///
    /// Routing order (100% off-UI):
    /// 1. Direct registry write when already running elevated.
    /// 2. UAC-free Named Pipe IPC via `rustmgr-svc` when connected.
    /// 3. Elevated headless CLI trampoline (`rustmgr.exe --enable-ifeo --no-shift-bypass`)
    ///    followed by bounded background status polling.
    pub(crate) fn action_enable_ifeo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.system_integration_busy {
            return;
        }
        self.system_integration_busy = true;
        cx.notify();

        let elevated = self.is_elevated;
        let use_service = self.service_connected;
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if elevated {
                        return match std::env::current_exe()
                            .map_err(sys_core::SysError::from)
                            .and_then(|exe| enable_ifeo(&exe))
                        {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        };
                    }

                    if use_service {
                        match ServiceClient::new().enable_ifeo() {
                            Ok(()) => {
                                return IntegrationActionOutcome::Completed(
                                    query_system_integration_snapshot(),
                                );
                            }
                            Err(err) if is_service_transport_error(&err) => {
                                // Service disappeared mid-flight; fall back cleanly to elevated trampoline.
                            }
                            Err(err) => {
                                return IntegrationActionOutcome::Failed {
                                    message: err.to_string(),
                                    snapshot: query_system_integration_snapshot(),
                                };
                            }
                        }
                    }

                    let trampoline_args =
                        vec![ENABLE_IFEO_ARG.to_string(), NO_SHIFT_BYPASS_ARG.to_string()];
                    match relaunch_current_exe_elevated(&trampoline_args) {
                        Ok(ElevationOutcome::Launched) => {
                            IntegrationActionOutcome::ElevatedTrampolineLaunched
                        }
                        Ok(ElevationOutcome::Cancelled) => IntegrationActionOutcome::Cancelled,
                        Ok(ElevationOutcome::AlreadyElevated) => match std::env::current_exe()
                            .map_err(sys_core::SysError::from)
                            .and_then(|exe| enable_ifeo(&exe))
                        {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        },
                        Err(err) => IntegrationActionOutcome::Failed {
                            message: err.to_string(),
                            snapshot: query_system_integration_snapshot(),
                        },
                    }
                })
                .await;

            let final_outcome = match outcome {
                IntegrationActionOutcome::ElevatedTrampolineLaunched => {
                    let mut latest = None;
                    for _ in 0..12 {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let snap = cx
                            .background_executor()
                            .spawn(async move { query_system_integration_snapshot() })
                            .await;
                        let done = snap.ifeo.is_enabled_self();
                        latest = Some(snap);
                        if done {
                            break;
                        }
                    }
                    let snap = match latest {
                        Some(s) => s,
                        None => {
                            cx.background_executor()
                                .spawn(async move { query_system_integration_snapshot() })
                                .await
                        }
                    };
                    if snap.ifeo.is_enabled_self() {
                        IntegrationActionOutcome::Completed(snap)
                    } else {
                        IntegrationActionOutcome::TrampolinePending(snap)
                    }
                }
                other => other,
            };

            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.system_integration_busy = false;
                    let s = tr(app.prefs.language);
                    match final_outcome {
                        IntegrationActionOutcome::Completed(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            app.notify_info(s.notif_ifeo_enabled, window, cx);
                        }
                        IntegrationActionOutcome::TrampolinePending(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            app.notify_subtle_info(s.notif_elevation_requested, window, cx);
                        }
                        IntegrationActionOutcome::Cancelled => {
                            app.notify_subtle_info(s.notif_uac_cancelled, window, cx);
                        }
                        IntegrationActionOutcome::Failed { message, snapshot } => {
                            app.apply_system_integration_snapshot(snapshot, cx);
                            app.notify_error(
                                format!("{}: {message}", s.notif_ifeo_failed),
                                window,
                                cx,
                            );
                        }
                        IntegrationActionOutcome::ElevatedTrampolineLaunched
                        | IntegrationActionOutcome::MissingServiceBinary => {}
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Disables IFEO Task Manager replacement. When `force` is `false`, only removes IFEO
    /// when it points to this `rustmgr.exe`; when `force` is `true`, clears any debugger entry.
    pub(crate) fn action_disable_ifeo(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.system_integration_busy {
            return;
        }
        self.system_integration_busy = true;
        cx.notify();

        let elevated = self.is_elevated;
        let use_service = self.service_connected;
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let run_direct = || {
                        if force {
                            disable_ifeo(None).map(|_| ())
                        } else {
                            std::env::current_exe()
                                .map_err(sys_core::SysError::from)
                                .and_then(|exe| disable_ifeo(Some(&exe)).map(|_| ()))
                        }
                    };

                    if elevated {
                        return match run_direct() {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        };
                    }

                    if use_service {
                        match ServiceClient::new().disable_ifeo(force) {
                            Ok(()) => {
                                return IntegrationActionOutcome::Completed(
                                    query_system_integration_snapshot(),
                                );
                            }
                            Err(err) if is_service_transport_error(&err) => {
                                // Service disconnected; fall through cleanly to elevated trampoline.
                            }
                            Err(err) => {
                                return IntegrationActionOutcome::Failed {
                                    message: err.to_string(),
                                    snapshot: query_system_integration_snapshot(),
                                };
                            }
                        }
                    }

                    let mut trampoline_args = vec![DISABLE_IFEO_ARG.to_string()];
                    if force {
                        trampoline_args.push(FORCE_ARG.to_string());
                    }
                    trampoline_args.push(NO_SHIFT_BYPASS_ARG.to_string());

                    match relaunch_current_exe_elevated(&trampoline_args) {
                        Ok(ElevationOutcome::Launched) => {
                            IntegrationActionOutcome::ElevatedTrampolineLaunched
                        }
                        Ok(ElevationOutcome::Cancelled) => IntegrationActionOutcome::Cancelled,
                        Ok(ElevationOutcome::AlreadyElevated) => match run_direct() {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        },
                        Err(err) => IntegrationActionOutcome::Failed {
                            message: err.to_string(),
                            snapshot: query_system_integration_snapshot(),
                        },
                    }
                })
                .await;

            let is_disabled_target = |ifeo: &IfeoStatus| {
                if force {
                    !ifeo.is_active()
                } else {
                    !ifeo.is_enabled_self()
                }
            };

            let final_outcome = match outcome {
                IntegrationActionOutcome::ElevatedTrampolineLaunched => {
                    let mut latest = None;
                    for _ in 0..12 {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let snap = cx
                            .background_executor()
                            .spawn(async move { query_system_integration_snapshot() })
                            .await;
                        let done = is_disabled_target(&snap.ifeo);
                        latest = Some(snap);
                        if done {
                            break;
                        }
                    }
                    let snap = match latest {
                        Some(s) => s,
                        None => {
                            cx.background_executor()
                                .spawn(async move { query_system_integration_snapshot() })
                                .await
                        }
                    };
                    if is_disabled_target(&snap.ifeo) {
                        IntegrationActionOutcome::Completed(snap)
                    } else {
                        IntegrationActionOutcome::TrampolinePending(snap)
                    }
                }
                other => other,
            };

            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.system_integration_busy = false;
                    let s = tr(app.prefs.language);
                    match final_outcome {
                        IntegrationActionOutcome::Completed(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            app.notify_info(s.notif_ifeo_disabled, window, cx);
                        }
                        IntegrationActionOutcome::TrampolinePending(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            app.notify_subtle_info(s.notif_elevation_requested, window, cx);
                        }
                        IntegrationActionOutcome::Cancelled => {
                            app.notify_subtle_info(s.notif_uac_cancelled, window, cx);
                        }
                        IntegrationActionOutcome::Failed { message, snapshot } => {
                            app.apply_system_integration_snapshot(snapshot, cx);
                            app.notify_error(
                                format!("{}: {message}", s.notif_ifeo_failed),
                                window,
                                cx,
                            );
                        }
                        IntegrationActionOutcome::ElevatedTrampolineLaunched
                        | IntegrationActionOutcome::MissingServiceBinary => {}
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Installs, starts, stops, or uninstalls the optional `rustmgr-svc` helper service off-UI,
    /// calling Windows SCM directly when elevated or invoking the corresponding elevated CLI
    /// trampoline (`--install-service` / `--start-service` / `--stop-service` / `--uninstall-service`)
    /// when running non-elevated.
    pub(crate) fn action_helper_service(
        &mut self,
        op: HelperServiceOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.system_integration_busy {
            return;
        }
        self.system_integration_busy = true;
        cx.notify();

        let elevated = self.is_elevated;
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let resolve_svc_binary = || -> Option<PathBuf> {
                        let exe = std::env::current_exe().ok()?;
                        let svc = service_ipc::helper_service_exe_path(&exe)?;
                        svc.is_file().then_some(svc)
                    };

                    if op == HelperServiceOp::InstallAndStart && resolve_svc_binary().is_none() {
                        return IntegrationActionOutcome::MissingServiceBinary;
                    }

                    let run_direct = || -> sys_core::Result<()> {
                        match op {
                            HelperServiceOp::InstallAndStart => {
                                let svc_exe = resolve_svc_binary().ok_or_else(|| {
                                    sys_core::SysError::NotFound {
                                        context: "sibling rustmgr-svc.exe not found".to_string(),
                                    }
                                })?;
                                service_ipc::install_and_start_service(&svc_exe)
                            }
                            HelperServiceOp::Start => service_ipc::start_service(),
                            HelperServiceOp::Stop => service_ipc::stop_service(),
                            HelperServiceOp::Uninstall => service_ipc::uninstall_service(),
                        }
                    };

                    if elevated {
                        return match run_direct() {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        };
                    }

                    let flag = match op {
                        HelperServiceOp::InstallAndStart => INSTALL_SERVICE_ARG,
                        HelperServiceOp::Start => START_SERVICE_ARG,
                        HelperServiceOp::Stop => STOP_SERVICE_ARG,
                        HelperServiceOp::Uninstall => UNINSTALL_SERVICE_ARG,
                    };
                    let trampoline_args = vec![flag.to_string(), NO_SHIFT_BYPASS_ARG.to_string()];

                    match relaunch_current_exe_elevated(&trampoline_args) {
                        Ok(ElevationOutcome::Launched) => {
                            IntegrationActionOutcome::ElevatedTrampolineLaunched
                        }
                        Ok(ElevationOutcome::Cancelled) => IntegrationActionOutcome::Cancelled,
                        Ok(ElevationOutcome::AlreadyElevated) => match run_direct() {
                            Ok(()) => IntegrationActionOutcome::Completed(
                                query_system_integration_snapshot(),
                            ),
                            Err(err) => IntegrationActionOutcome::Failed {
                                message: err.to_string(),
                                snapshot: query_system_integration_snapshot(),
                            },
                        },
                        Err(err) => IntegrationActionOutcome::Failed {
                            message: err.to_string(),
                            snapshot: query_system_integration_snapshot(),
                        },
                    }
                })
                .await;

            let matches_target = |snap: &SystemIntegrationSnapshot, require_pipe: bool| match op {
                HelperServiceOp::InstallAndStart | HelperServiceOp::Start => {
                    snap.service_info.state == HelperServiceState::Running
                        && (!require_pipe || snap.service_connected)
                }
                HelperServiceOp::Stop => {
                    snap.service_info.state == HelperServiceState::Stopped
                        && !snap.service_connected
                }
                HelperServiceOp::Uninstall => {
                    snap.service_info.state == HelperServiceState::NotInstalled
                        && !snap.service_connected
                }
            };

            let final_outcome = match outcome {
                IntegrationActionOutcome::Completed(mut snap) => {
                    // When starting directly as Admin, give the Named Pipe server a brief moment
                    // to bind so the TitleBar `Service` indicator updates immediately.
                    if matches!(
                        op,
                        HelperServiceOp::InstallAndStart | HelperServiceOp::Start
                    ) && !snap.service_connected
                    {
                        for _ in 0..5 {
                            cx.background_executor()
                                .timer(Duration::from_millis(200))
                                .await;
                            snap = cx
                                .background_executor()
                                .spawn(async move { query_system_integration_snapshot() })
                                .await;
                            if snap.service_connected {
                                break;
                            }
                        }
                    }
                    IntegrationActionOutcome::Completed(snap)
                }
                IntegrationActionOutcome::ElevatedTrampolineLaunched => {
                    let mut latest = None;
                    for attempt in 0..24 {
                        cx.background_executor()
                            .timer(Duration::from_millis(250))
                            .await;
                        let snap = cx
                            .background_executor()
                            .spawn(async move { query_system_integration_snapshot() })
                            .await;
                        let require_pipe = attempt < 16;
                        let done = matches_target(&snap, require_pipe);
                        latest = Some(snap);
                        if done {
                            break;
                        }
                    }
                    let snap = match latest {
                        Some(s) => s,
                        None => {
                            cx.background_executor()
                                .spawn(async move { query_system_integration_snapshot() })
                                .await
                        }
                    };
                    if matches_target(&snap, false) {
                        IntegrationActionOutcome::Completed(snap)
                    } else {
                        IntegrationActionOutcome::TrampolinePending(snap)
                    }
                }
                other => other,
            };

            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    app.system_integration_busy = false;
                    let s = tr(app.prefs.language);
                    match final_outcome {
                        IntegrationActionOutcome::Completed(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            if app.services_list.is_some() {
                                app.refresh_services_list(cx);
                            }
                            let msg = match op {
                                HelperServiceOp::InstallAndStart => s.notif_helper_svc_installed,
                                HelperServiceOp::Start => s.notif_helper_svc_started,
                                HelperServiceOp::Stop => s.notif_helper_svc_stopped,
                                HelperServiceOp::Uninstall => s.notif_helper_svc_uninstalled,
                            };
                            app.notify_info(msg, window, cx);
                        }
                        IntegrationActionOutcome::TrampolinePending(snap) => {
                            app.apply_system_integration_snapshot(snap, cx);
                            if app.services_list.is_some() {
                                app.refresh_services_list(cx);
                            }
                            app.notify_subtle_info(s.notif_elevation_requested, window, cx);
                        }
                        IntegrationActionOutcome::MissingServiceBinary => {
                            app.refresh_system_integration_status(cx);
                            app.notify_error(s.notif_helper_svc_no_binary, window, cx);
                        }
                        IntegrationActionOutcome::Cancelled => {
                            app.notify_subtle_info(s.notif_uac_cancelled, window, cx);
                        }
                        IntegrationActionOutcome::Failed { message, snapshot } => {
                            app.apply_system_integration_snapshot(snapshot, cx);
                            app.notify_error(
                                format!("{}: {message}", s.notif_helper_svc_failed),
                                window,
                                cx,
                            );
                        }
                        IntegrationActionOutcome::ElevatedTrampolineLaunched => {}
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }
}

/// Queries IFEO status, SCM service installation state, sibling binary presence, and Named Pipe
/// reachability. Blocking Win32 helper — MUST only be invoked on `cx.background_executor()`.
pub(crate) fn query_system_integration_snapshot() -> SystemIntegrationSnapshot {
    let current_exe = std::env::current_exe().ok();
    let ifeo = current_exe
        .as_deref()
        .map(query_ifeo_status)
        .unwrap_or_else(|| IfeoStatus::Error("unable to resolve current executable".to_string()));
    let service_info = current_exe
        .as_deref()
        .map(service_ipc::query_service_info)
        .unwrap_or(HelperServiceInfo {
            state: HelperServiceState::Unknown(0),
            binary_present: false,
            binary_path: None,
        });
    let service_connected = service_ipc::is_service_reachable();
    SystemIntegrationSnapshot {
        ifeo,
        service_info,
        service_connected,
    }
}

/// Returns `true` if `err` indicates the helper-service Named Pipe is unreachable or timed out
/// (as opposed to a policy/permission rejection returned by a live service).
pub(crate) fn is_service_transport_error(err: &sys_core::SysError) -> bool {
    match err {
        sys_core::SysError::Io(_) | sys_core::SysError::Timeout { .. } => true,
        sys_core::SysError::NotFound { context } => {
            context.contains("pipe")
                || context.contains("CreateFileW")
                || context.contains("WaitNamedPipeW")
        }
        _ => false,
    }
}

/// Executes `direct` Win32 process control first; if it returns `AccessDenied` and the helper
/// service is connected, transparently retries via [`ServiceClient`] on the same background thread.
/// Returns `(result, service_dropped)`.
pub(crate) fn retry_via_service<T, FDirect, FService>(
    use_service: bool,
    direct: FDirect,
    via_service: FService,
) -> (sys_core::Result<T>, bool)
where
    FDirect: FnOnce() -> sys_core::Result<T>,
    FService: FnOnce(&ServiceClient) -> sys_core::Result<T>,
{
    match direct() {
        Ok(val) => (Ok(val), false),
        Err(err) if use_service && err.is_access_denied() => {
            let client = ServiceClient::new();
            match via_service(&client) {
                Ok(val) => (Ok(val), false),
                Err(svc_err) if is_service_transport_error(&svc_err) => (Err(err), true),
                Err(svc_err) => (Err(svc_err), false),
            }
        }
        Err(err) => (Err(err), false),
    }
}
