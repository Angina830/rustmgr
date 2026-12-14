use std::path::PathBuf;

use gpui::{Context, Window, prelude::*};
use rustc_hash::FxHashMap;
use sys_core::process::ProcessInfo;
use sys_core::services::{
    ServiceInfo, enumerate_services, restart_service, start_service, stop_service,
};
use sys_core::startup::{StartupEntry, enumerate_startup_entries, set_startup_enabled};

use crate::export::{
    ExportFormat, export_processes_csv, export_processes_json, export_services_csv,
    export_services_json, suggested_export_filename,
};
use crate::i18n::tr;
use crate::process_model::ProcessDisplayRow;
use crate::views;

use super::*;

impl RustMgrApp {
    pub(crate) fn refresh_startup_entries(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move { enumerate_startup_entries() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.startup_entries = Some(entries);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn action_toggle_startup(
        &mut self,
        entry: StartupEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = !entry.enabled;
        let name = entry.name.clone();
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    set_startup_enabled(&entry, target)?;
                    Ok::<Vec<StartupEntry>, sys_core::SysError>(enumerate_startup_entries())
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok(entries) => {
                        app.startup_entries = Some(entries);
                        let st = if target {
                            tr(app.prefs.language).startup_enabled
                        } else {
                            tr(app.prefs.language).startup_disabled
                        };
                        app.notify_info(format!("{name}: {st}"), window, cx);
                        cx.notify();
                    }
                    Err(e) => {
                        app.notify_error(format!("{name}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn refresh_services_list(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { enumerate_services() })
                .await;
            if let Ok(list) = result {
                let _ = this.update(cx, |app, cx| {
                    app.services_list = Some(list);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn run_service_action<F>(
        &mut self,
        label: String,
        action: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let msg = action()?;
                    let refreshed = enumerate_services().ok();
                    Ok::<(String, Option<Vec<ServiceInfo>>), String>((msg, refreshed))
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok((msg, list)) => {
                        if let Some(svcs) = list {
                            app.services_list = Some(svcs);
                        }
                        app.poller.refresh_now();
                        app.notify_info(msg, window, cx);
                        cx.notify();
                    }
                    Err(e) => {
                        app.notify_error(format!("{label}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_start_service(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nm = name.clone();
        let s = tr(self.prefs.language);
        let ok_word = s.notif_svc_started;
        self.run_service_action(
            format!("{} {name}", s.services_start),
            move || {
                start_service(&nm)
                    .map(|()| format!("{nm}: {ok_word}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_stop_service(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nm = name.clone();
        let s = tr(self.prefs.language);
        let ok_word = s.notif_svc_stopped;
        self.run_service_action(
            format!("{} {name}", s.services_stop),
            move || {
                stop_service(&nm)
                    .map(|()| format!("{nm}: {ok_word}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_restart_service(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nm = name.clone();
        let s = tr(self.prefs.language);
        let ok_word = s.notif_svc_restarted;
        self.run_service_action(
            format!("{} {name}", s.services_restart),
            move || {
                restart_service(&nm)
                    .map(|()| format!("{nm}: {ok_word}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn jump_to_details_pid(
        &mut self,
        pid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_active_tab(ActiveTab::Details, cx);
        self.extra_search_clear_pending = false;
        let pid_str = pid.to_string();
        self.extra_search_input
            .update(cx, |inp, cx| inp.set_value(pid_str.clone(), window, cx));
        self.extra_search_query = pid_str.into();
        if let Some(proc) = self.snapshot.processes.iter().find(|p| p.pid == pid) {
            self.select_process_row(Some(proc.key()), Some(pid), None, None, cx);
        }
        cx.notify();
    }

    // --- Notifications & Process Actions ---

    pub(crate) fn action_export_table(
        &mut self,
        scope: ExportScope,
        format: ExportFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let default_dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|home| {
                let desktop = home.join("Desktop");
                if desktop.is_dir() { desktop } else { home }
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = suggested_export_filename(scope.slug(), format);

        enum ExportPayload {
            Processes(Vec<ProcessInfo>, FxHashMap<u32, f32>),
            Services(Vec<ServiceInfo>),
        }

        let (row_count, payload) = match scope {
            ExportScope::Processes => {
                self.ensure_projected();
                let mut indices = Vec::new();
                for row in &self.projected.rows {
                    if let ProcessDisplayRow::Process { index, .. } = row {
                        indices.push(*index);
                    }
                }
                let list: Vec<ProcessInfo> = indices
                    .into_iter()
                    .filter_map(|idx| self.snapshot.processes.get(idx).cloned())
                    .collect();
                (
                    list.len(),
                    ExportPayload::Processes(
                        list,
                        self.snapshot.gpu.per_process_gpu_percent.clone(),
                    ),
                )
            }
            ExportScope::Details => {
                let indices = views::extra_tabs::sorted_filtered_details_indices(
                    &self.snapshot.processes,
                    self.extra_search_query.as_ref(),
                    self.details_sort,
                );
                let list: Vec<ProcessInfo> = indices
                    .into_iter()
                    .filter_map(|idx| self.snapshot.processes.get(idx).cloned())
                    .collect();
                (
                    list.len(),
                    ExportPayload::Processes(
                        list,
                        self.snapshot.gpu.per_process_gpu_percent.clone(),
                    ),
                )
            }
            ExportScope::Services => {
                let list = views::extra_tabs::sorted_filtered_services(
                    self.services_list.as_deref(),
                    self.services_filter,
                    self.extra_search_query.as_ref(),
                );
                (list.len(), ExportPayload::Services(list))
            }
        };

        let rx = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        let window_handle = window.window_handle();
        let ok_prefix = s.notif_exported_prefix;
        let rows_word = s.notif_exported_rows_word;
        let fail_prefix = s.notif_export_failed;

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest_path))) = rx.await else {
                return;
            };
            let write_res = cx
                .background_executor()
                .spawn(async move {
                    let content = match (payload, format) {
                        (ExportPayload::Processes(list, gpu), ExportFormat::Csv) => {
                            export_processes_csv(&list, &gpu)
                        }
                        (ExportPayload::Processes(list, gpu), ExportFormat::Json) => {
                            export_processes_json(&list, &gpu)
                                .map_err(|e| std::io::Error::other(e.to_string()))?
                        }
                        (ExportPayload::Services(list), ExportFormat::Csv) => {
                            export_services_csv(&list)
                        }
                        (ExportPayload::Services(list), ExportFormat::Json) => {
                            export_services_json(&list)
                                .map_err(|e| std::io::Error::other(e.to_string()))?
                        }
                    };
                    std::fs::write(&dest_path, content.as_bytes())?;
                    Ok::<PathBuf, std::io::Error>(dest_path)
                })
                .await;

            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match write_res {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        app.notify_info(
                            format!("{ok_prefix} {row_count} {rows_word} → {name}"),
                            window,
                            cx,
                        );
                    }
                    Err(e) => {
                        app.notify_error(format!("{fail_prefix}: {e}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }
}
