use std::path::PathBuf;

use gpui::{App, ClipboardItem, Context, SharedString, Window, prelude::*};
use gpui_component::WindowExt as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::notification::{Notification, NotificationType};
use sys_core::inspector::{DumpKind, default_dump_path, inspect_peb, write_process_minidump};
use sys_core::process::{
    ProcessPriority, compute_file_sha256, get_affinity, google_process_search_url,
    is_windows_explorer, kill_process, kill_process_tree, open_file_location, open_file_properties,
    open_url_in_browser, restart_explorer, restart_process, resume_process, run_new_task,
    set_affinity, set_efficiency_mode, set_priority, suspend_process, virustotal_file_url,
};
use sys_core::service_ipc::ServiceClient;

use crate::format::format_bytes;
use crate::i18n::{priority_label_i18n, tr};
use crate::views;

use super::*;

impl RustMgrApp {
    pub(crate) fn notify_info(
        &self,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.push_notification(
            Notification::new()
                .message(message)
                .with_type(NotificationType::Success),
            cx,
        );
        window.refresh();
    }

    pub(crate) fn notify_subtle_info(
        &self,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.push_notification(
            Notification::new()
                .message(message)
                .with_type(NotificationType::Info),
            cx,
        );
        window.refresh();
    }

    pub(crate) fn notify_error(
        &self,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.push_notification(
            Notification::new()
                .message(message)
                .with_type(NotificationType::Error),
            cx,
        );
        window.refresh();
    }

    /// Runs a blocking Win32 action on the background executor and reports via Notification.
    pub(crate) fn run_process_action<F>(
        &mut self,
        label: String,
        action: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        self.run_process_action_checked(label, move || (action(), false), window, cx);
    }

    /// Runs a blocking Win32 action (with optional helper-service fallback) on the background
    /// executor, marking `service_connected = false` if the helper pipe became unreachable.
    pub(super) fn run_process_action_checked<F>(
        &mut self,
        label: String,
        action: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> (Result<String, String>, bool) + Send + 'static,
    {
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let (outcome, service_dropped) = cx
                .background_executor()
                .spawn(async move { action() })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    if service_dropped {
                        app.service_connected = false;
                        cx.notify();
                    }
                    match outcome {
                        Ok(ok_msg) => {
                            app.poller.refresh_now();
                            app.notify_info(ok_msg, window, cx);
                        }
                        Err(err_msg) => {
                            app.notify_error(format!("{label}: {err_msg}"), window, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_kill(
        &mut self,
        pid: u32,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_windows_explorer(&name) {
            self.action_restart_explorer(pid, window, cx);
            return;
        }
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_terminated;
        let use_service = self.service_connected;
        self.run_process_action_checked(
            format!("{} {name}", s.end_task),
            move || {
                let (res, dropped) = retry_via_service(
                    use_service,
                    || kill_process(pid),
                    |client| client.terminate_process(pid, false),
                );
                (
                    res.map(|()| format!("{ok_prefix}: {name} (PID {pid})"))
                        .map_err(|e| e.to_string()),
                    dropped,
                )
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_restart_explorer(
        &mut self,
        pid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let msg = s.notif_explorer_restarted;
        self.run_process_action(
            s.restart_explorer.to_string(),
            move || {
                restart_explorer(pid)
                    .map(|()| msg.to_string())
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_kill_tree(
        &mut self,
        pid: u32,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_windows_explorer(&name) {
            self.action_restart_explorer(pid, window, cx);
            return;
        }
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_tree_terminated;
        let denied_word = s.notif_tree_denied_suffix;
        let use_service = self.service_connected;
        self.run_process_action_checked(
            format!("{} ({name})", s.ctx_end_tree),
            move || {
                let mut service_dropped = false;
                let res = match kill_process_tree(pid) {
                    Ok(mut report) => {
                        if use_service && !report.failed.is_empty() {
                            let client = ServiceClient::new();
                            if report.terminated.is_empty() {
                                match client.terminate_process(pid, true) {
                                    Ok(()) => {
                                        let count = report.failed.len().max(1);
                                        return (
                                            Ok(format!("{ok_prefix}: {name} ({count})")),
                                            false,
                                        );
                                    }
                                    Err(svc_err) if is_service_transport_error(&svc_err) => {
                                        service_dropped = true;
                                    }
                                    Err(svc_err) => {
                                        return (Err(svc_err.to_string()), false);
                                    }
                                }
                            } else {
                                let prev_failed = std::mem::take(&mut report.failed);
                                for (failed_pid, prev_err) in prev_failed {
                                    if service_dropped {
                                        report.failed.push((failed_pid, prev_err));
                                        continue;
                                    }
                                    match client.terminate_process(failed_pid, false) {
                                        Ok(()) => report.terminated.push(failed_pid),
                                        Err(svc_err) if is_service_transport_error(&svc_err) => {
                                            service_dropped = true;
                                            report.failed.push((failed_pid, prev_err));
                                        }
                                        Err(svc_err) => {
                                            report.failed.push((failed_pid, svc_err.to_string()));
                                        }
                                    }
                                }
                            }
                        }

                        if report.failed.is_empty() {
                            Ok(format!("{ok_prefix}: {name} ({})", report.terminated.len()))
                        } else {
                            Ok(format!(
                                "{ok_prefix}: {name} ({}, {} {denied_word})",
                                report.terminated.len(),
                                report.failed.len()
                            ))
                        }
                    }
                    Err(err) if use_service && err.is_access_denied() => {
                        match ServiceClient::new().terminate_process(pid, true) {
                            Ok(()) => Ok(format!("{ok_prefix}: {name}")),
                            Err(svc_err) if is_service_transport_error(&svc_err) => {
                                service_dropped = true;
                                Err(err.to_string())
                            }
                            Err(svc_err) => Err(svc_err.to_string()),
                        }
                    }
                    Err(err) => Err(err.to_string()),
                };
                (res, service_dropped)
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_toggle_suspend(
        &mut self,
        pid: u32,
        name: String,
        is_suspended: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let use_service = self.service_connected;
        if is_suspended {
            let ok_prefix = s.notif_resumed;
            self.run_process_action_checked(
                format!("{} {name}", s.resume),
                move || {
                    let (res, dropped) = retry_via_service(
                        use_service,
                        || resume_process(pid),
                        |client| client.resume_process(pid),
                    );
                    (
                        res.map(|()| format!("{ok_prefix}: {name} (PID {pid})"))
                            .map_err(|e| e.to_string()),
                        dropped,
                    )
                },
                window,
                cx,
            );
        } else {
            let ok_prefix = s.notif_suspended;
            self.run_process_action_checked(
                format!("{} {name}", s.pause),
                move || {
                    let (res, dropped) = retry_via_service(
                        use_service,
                        || suspend_process(pid),
                        |client| client.suspend_process(pid),
                    );
                    (
                        res.map(|()| format!("{ok_prefix}: {name} (PID {pid})"))
                            .map_err(|e| e.to_string()),
                        dropped,
                    )
                },
                window,
                cx,
            );
        }
    }

    pub(crate) fn action_toggle_eco(
        &mut self,
        pid: u32,
        name: String,
        currently_eco: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = !currently_eco;
        let s = tr(self.prefs.language);
        let ok_prefix = if target {
            s.notif_eco_enabled
        } else {
            s.notif_eco_disabled
        };
        let use_service = self.service_connected;
        self.run_process_action_checked(
            format!("EcoQoS ({name})"),
            move || {
                let (res, dropped) = retry_via_service(
                    use_service,
                    || set_efficiency_mode(pid, target),
                    |client| client.set_eco_qos(pid, target),
                );
                (
                    res.map(|()| format!("{ok_prefix}: {name} (PID {pid})"))
                        .map_err(|e| e.to_string()),
                    dropped,
                )
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_set_priority(
        &mut self,
        pid: u32,
        name: String,
        priority: ProcessPriority,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let lbl = priority_label_i18n(priority, self.prefs.language);
        let use_service = self.service_connected;
        self.run_process_action_checked(
            format!("{} ({name})", s.col_priority),
            move || {
                let (res, dropped) = retry_via_service(
                    use_service,
                    || set_priority(pid, priority),
                    |client| client.set_priority(pid, priority),
                );
                (
                    res.map(|()| format!("{name} (PID {pid}) → {lbl}"))
                        .map_err(|e| e.to_string()),
                    dropped,
                )
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_open_location(
        &mut self,
        path: Option<PathBuf>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let Some(path) = path else {
            self.notify_error(format!("{}: {name}", s.notif_path_unavailable), window, cx);
            return;
        };
        self.run_process_action(
            format!("{} ({name})", s.ctx_open_location),
            move || {
                open_file_location(&path)
                    .map(|()| format!("{}", path.display()))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    /// Exports an on-demand Windows `.dmp` minidump (`DumpKind::Mini` or `DumpKind::Full`)
    /// completely off the UI thread via `dbghelp.dll`, reporting progress and saved path/size.
    pub(crate) fn action_create_dump(
        &mut self,
        pid: u32,
        name: String,
        kind: DumpKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        if !can_dump_process(pid) {
            self.notify_error(
                format!("{}: {name} (PID {pid})", s.notif_dump_failed),
                window,
                cx,
            );
            return;
        }
        self.notify_subtle_info(
            format!("{}: {name} (PID {pid})", s.notif_dump_starting),
            window,
            cx,
        );
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let out_path = default_dump_path(&name, pid, kind);
                    write_process_minidump(pid, &out_path, kind)
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    let s = tr(app.prefs.language);
                    match outcome {
                        Ok(res) => {
                            app.notify_info(
                                format!(
                                    "{}: {} ({})",
                                    s.notif_dump_saved,
                                    res.path.display(),
                                    format_bytes(res.bytes_written)
                                ),
                                window,
                                cx,
                            );
                        }
                        Err(err) => {
                            app.notify_error(format!("{}: {err}", s.notif_dump_failed), window, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn open_run_task_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let placeholder = tr(self.prefs.language).dlg_run_placeholder;
        let cmd_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let state_entity = cx.new(|_| RunTaskDialogState::default());
        let app_entity = cx.entity();
        let palette = self.palette.clone();
        let lang = self.prefs.language;

        // Pressing Enter inside the Run New Task input submits immediately (matching Task Manager),
        // guarded by `try_claim_submit()` so `Dialog`'s own `Confirm` action cannot double-launch.
        let state_for_enter = state_entity.clone();
        self.run_task_sub = Some(cx.subscribe_in(
            &cmd_input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let cmd = input.read(cx).value().to_string();
                    if !cmd.trim().is_empty() {
                        let (claimed, elevated) = state_for_enter
                            .update(cx, |st, _| (st.try_claim_submit(), st.elevated));
                        if claimed {
                            window.close_dialog(cx);
                            this.action_run_new_task(cmd, elevated, window, cx);
                        }
                    }
                }
            },
        ));

        views::processes::show_run_task_dialog(
            app_entity,
            cmd_input.clone(),
            state_entity,
            palette,
            lang,
            window,
            cx,
        );
        cmd_input.update(cx, |inp, cx| inp.focus(window, cx));
        window.refresh();
    }

    pub(crate) fn action_run_new_task(
        &mut self,
        command_line: String,
        elevated: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefix = tr(self.prefs.language).notif_task_launched;
        let display_cmd = command_line.trim().to_string();
        self.run_process_action(
            display_cmd.clone(),
            move || {
                run_new_task(&command_line, elevated)
                    .map(|()| format!("{prefix}: {display_cmd}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn open_affinity_dialog(
        &mut self,
        pid: u32,
        process_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let window_handle = window.window_handle();
        let app_entity = cx.entity();
        let palette = self.palette.clone();
        let lang = self.prefs.language;
        cx.spawn(async move |_, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { get_affinity(pid) })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| match res {
                Ok(aff) => {
                    if window.has_active_dialog(cx) {
                        return;
                    }
                    let editor = cx.new(|_| AffinityEditorState {
                        pid,
                        process_name,
                        system_mask: aff.system_mask,
                        selected_mask: aff.process_mask,
                    });
                    views::processes::show_affinity_dialog(
                        app_entity.clone(),
                        editor,
                        palette,
                        lang,
                        window,
                        cx,
                    );
                    app_entity.update(cx, |_, cx| cx.notify());
                    window.refresh();
                }
                Err(e) => {
                    app_entity.update(cx, |this, cx| {
                        let err_prefix = tr(this.prefs.language).notif_affinity_err;
                        this.notify_error(
                            format!("{err_prefix} ({process_name}): {e}"),
                            window,
                            cx,
                        );
                    });
                }
            });
        })
        .detach();
    }

    pub(crate) fn apply_affinity(
        &mut self,
        pid: u32,
        name: String,
        mask: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_affinity_updated;
        let cores_word = s.dlg_cores;
        self.run_process_action(
            format!("{} ({name})", s.dlg_affinity_title),
            move || {
                set_affinity(pid, mask)
                    .map(|()| {
                        format!(
                            "{ok_prefix}: {name} (PID {pid}) — {} {cores_word}",
                            mask.count_ones()
                        )
                    })
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    // --- Keyboard Action Handlers ---

    pub(crate) fn action_restart_process(
        &mut self,
        pid: u32,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_windows_explorer(&name) {
            self.action_restart_explorer(pid, window, cx);
            return;
        }
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_restarted;
        let label = format!("{} ({name})", s.ctx_restart_process);
        self.run_process_action(
            label,
            move || {
                restart_process(pid, None)
                    .map(|new_pid| match new_pid {
                        Some(np) => format!("{ok_prefix}: {name} (PID {pid} → {np})"),
                        None => format!("{ok_prefix}: {name}"),
                    })
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_open_properties(
        &mut self,
        exe_path: Option<PathBuf>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = exe_path else {
            self.notify_error(
                format!("{}: {name}", tr(self.prefs.language).notif_path_unavailable),
                window,
                cx,
            );
            return;
        };
        if let Err(err) = open_file_properties(&path) {
            self.notify_error(format!("{name}: {err}"), window, cx);
        }
    }

    pub(crate) fn action_copy_command_line(
        &mut self,
        pid: u32,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inspector.target_key.is_some_and(|k| k.pid == pid)
            && let LoadState::Loaded(peb) = &self.inspector.peb
        {
            match peb
                .command_line
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
            {
                None => {
                    self.notify_error(
                        format!(
                            "{name}: {}",
                            tr(self.prefs.language).notif_cmdline_unavailable
                        ),
                        window,
                        cx,
                    );
                }
                Some(cmd) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(cmd.to_string()));
                    self.notify_subtle_info(
                        format!("{}: {name}", tr(self.prefs.language).notif_copied_cmdline),
                        window,
                        cx,
                    );
                }
            }
            return;
        }

        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { inspect_peb(pid) })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok(peb) => match peb
                        .command_line
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                    {
                        Some(cmd) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(cmd.to_string()));
                            app.notify_subtle_info(
                                format!("{}: {name}", tr(app.prefs.language).notif_copied_cmdline),
                                window,
                                cx,
                            );
                        }
                        None => {
                            app.notify_error(
                                format!(
                                    "{name}: {}",
                                    tr(app.prefs.language).notif_cmdline_unavailable
                                ),
                                window,
                                cx,
                            );
                        }
                    },
                    Err(e) => {
                        app.notify_error(format!("{name}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_search_online(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = google_process_search_url(&name);
        if let Err(err) = open_url_in_browser(&url) {
            self.notify_error(format!("{name}: {err}"), window, cx);
        }
    }

    pub(crate) fn action_virustotal_sha256(
        &mut self,
        exe_path: Option<PathBuf>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = exe_path else {
            self.notify_error(
                format!("{}: {name}", tr(self.prefs.language).notif_path_unavailable),
                window,
                cx,
            );
            return;
        };
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let hash = compute_file_sha256(&path)?;
                    let url = virustotal_file_url(&hash);
                    open_url_in_browser(&url)?;
                    Ok::<String, sys_core::SysError>(hash)
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok(_) => {
                        app.notify_subtle_info(
                            format!("{}: {name}", tr(app.prefs.language).notif_vt_opened),
                            window,
                            cx,
                        );
                    }
                    Err(e) => {
                        app.notify_error(format!("{name}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn open_shortcuts_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        views::settings::show_shortcuts_dialog(
            self.palette.clone(),
            self.prefs.language,
            window,
            cx,
        );
        window.refresh();
    }
}
