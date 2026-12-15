use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, Entity, SharedString, Window, prelude::*};
use gpui_component::WindowExt as _;
use gpui_component::input::{InputEvent, InputState};
use rustc_hash::FxHashSet;
use sys_core::inspector::handles::enumerate_process_handles_cancellable;
use sys_core::inspector::{
    ModuleInfo, SignatureStatus, enumerate_process_modules, enumerate_process_sockets,
    enumerate_process_threads, find_file_lockers, find_sockets_by_port, global_signature_cache,
    inspect_memory_map, inspect_peb, inspect_token, parse_port_query, resume_thread,
    suspend_thread, terminate_thread,
};
use sys_core::process::{is_windows_explorer, kill_process, process_group_key, restart_explorer};
use sys_core::service_ipc::ServiceClient;

use crate::i18n::tr;
use crate::process_model::{PinnedTarget, find_target_row_index};
use crate::views;

use super::*;

impl RustMgrApp {
    /// Resolves `:PORT` / `port:PORT` search queries off the UI thread via `GetExtendedTcpTable`/`GetExtendedUdpTable`.
    pub(crate) fn trigger_port_search_if_needed(&mut self, cx: &mut Context<Self>) {
        let Some(port) = parse_port_query(self.search_query.as_ref()) else {
            if self.port_search_cache.is_some() {
                self.port_search_cache = None;
            }
            return;
        };
        self.port_search_gen = self.port_search_gen.wrapping_add(1);
        let req_gen = self.port_search_gen;
        cx.spawn(async move |this, cx| {
            let pids: FxHashSet<u32> = cx
                .background_executor()
                .spawn(async move {
                    find_sockets_by_port(port)
                        .into_iter()
                        .map(|s| s.pid)
                        .collect()
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.port_search_gen == req_gen
                    && parse_port_query(app.search_query.as_ref()) == Some(port)
                {
                    app.port_search_cache = Some((port, pids));
                    app.projected_dirty = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Synchronizes deep inspector background loads with the current selection & active inspector tab.
    pub(crate) fn sync_inspector_for_selection(&mut self, cx: &mut Context<Self>) {
        let key = self.selected_process;
        if self.inspector.target_key != key {
            self.inspector.reset_for_target(key);
        }
        if !self.prefs.show_process_inspector {
            return;
        }
        let Some(sel) = key else {
            return;
        };
        let pid = sel.pid;

        // Always load Overview (PEB + Token) when idle so the Overview cards populate immediately.
        if matches!(self.inspector.peb, LoadState::Idle)
            && matches!(self.inspector.token, LoadState::Idle)
        {
            self.load_inspector_overview(pid, cx);
        }

        // Also eagerly load the currently selected non-Overview tab if it is Idle.
        match self.inspector.active_tab {
            InspectorTab::Overview => {}
            InspectorTab::Threads => {
                if matches!(self.inspector.threads, LoadState::Idle) {
                    self.load_inspector_threads(pid, true, cx);
                }
            }
            InspectorTab::Modules => {
                if matches!(self.inspector.modules, LoadState::Idle) {
                    self.load_inspector_modules(pid, cx);
                }
            }
            InspectorTab::Network => {
                if matches!(self.inspector.sockets, LoadState::Idle) {
                    self.load_inspector_sockets(pid, cx);
                }
            }
            InspectorTab::Handles => {
                if matches!(self.inspector.handles, LoadState::Idle) {
                    self.load_inspector_handles(pid, cx);
                }
            }
            InspectorTab::Memory => {
                if matches!(self.inspector.memory_map, LoadState::Idle) {
                    self.load_inspector_memory(pid, cx);
                }
            }
        }
    }

    /// Switches the active tab inside the right-hand Process Inspector drawer.
    pub(crate) fn set_inspector_tab(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        if self.inspector.active_tab == tab {
            return;
        }
        let prev = self.inspector.active_tab;
        match prev {
            InspectorTab::Overview => {}
            InspectorTab::Threads => self.inspector.release_threads(),
            InspectorTab::Modules => self.inspector.release_modules(),
            InspectorTab::Network => self.inspector.release_sockets(),
            InspectorTab::Handles => self.inspector.release_handles(),
            InspectorTab::Memory => self.inspector.release_memory(),
        }
        self.inspector.active_tab = tab;
        self.reset_scroll_to_top(ScrollTarget::Inspector);
        self.reset_scroll_to_top(ScrollTarget::InspectorList);
        self.sync_inspector_for_selection(cx);
        cx.notify();
    }

    /// Updates the Memory Map filter chip and resets the virtualized inspector list to the top.
    pub(crate) fn set_memory_filter(&mut self, filter: MemoryRegionFilter, cx: &mut Context<Self>) {
        if self.inspector.memory_filter == filter {
            return;
        }
        self.inspector.memory_filter = filter;
        self.reset_scroll_to_top(ScrollTarget::InspectorList);
        cx.notify();
    }

    /// Forces a fresh off-UI refresh of the active Deep Process Inspector tab.
    /// Each per-tab loader bumps its own monotonic generation so stale in-flight requests
    /// (including streaming module signature verification batches) are discarded cleanly.
    pub(crate) fn refresh_active_inspector_tab(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.selected_process else {
            return;
        };
        let pid = sel.pid;
        match self.inspector.active_tab {
            InspectorTab::Overview => self.load_inspector_overview(pid, cx),
            InspectorTab::Threads => self.load_inspector_threads(pid, false, cx),
            InspectorTab::Modules => self.load_inspector_modules(pid, cx),
            InspectorTab::Network => self.load_inspector_sockets(pid, cx),
            InspectorTab::Handles => self.load_inspector_handles(pid, cx),
            InspectorTab::Memory => self.load_inspector_memory(pid, cx),
        }
        cx.notify();
    }

    pub(super) fn load_inspector_overview(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_overview_gen();
        self.inspector.peb = LoadState::Loading;
        self.inspector.token = LoadState::Loading;
        let use_service = self.service_connected;
        cx.spawn(async move |this, cx| {
            let (peb_res, tok_res, service_dropped) = cx
                .background_executor()
                .spawn(async move {
                    let mut peb_res = inspect_peb(pid);
                    let mut tok_res = inspect_token(pid);
                    let need_peb = matches!(&peb_res, Err(e) if e.is_access_denied());
                    let need_tok = matches!(&tok_res, Err(e) if e.is_access_denied());
                    let mut service_dropped = false;

                    if use_service && (need_peb || need_tok) {
                        match ServiceClient::new().inspect_process(pid) {
                            Ok(elev) => {
                                if need_peb && let Some(peb) = elev.peb {
                                    peb_res = Ok(peb);
                                }
                                if need_tok && let Some(tok) = elev.token {
                                    tok_res = Ok(tok);
                                }
                            }
                            Err(err) if is_service_transport_error(&err) => {
                                service_dropped = true;
                            }
                            Err(_) => {}
                        }
                    }

                    (peb_res, tok_res, service_dropped)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if service_dropped {
                    app.service_connected = false;
                }
                if app.inspector.overview_gen != req_gen {
                    if service_dropped {
                        cx.notify();
                    }
                    return;
                }
                app.inspector.peb = map_sys_result(peb_res);
                app.inspector.token = map_sys_result(tok_res);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_inspector_threads(
        &mut self,
        pid: u32,
        auto_followup: bool,
        cx: &mut Context<Self>,
    ) {
        let req_gen = self.inspector.next_threads_gen();
        if matches!(self.inspector.threads, LoadState::Idle) {
            self.inspector.threads = LoadState::Loading;
        }
        let cached_mods: Option<Vec<ModuleInfo>> = match &self.inspector.modules {
            LoadState::Loaded(mods) if !mods.is_empty() => Some(mods.clone()),
            _ => None,
        };
        let prev_sample = self
            .inspector
            .prev_thread_sample
            .clone()
            .filter(|s| s.pid == pid);

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let resolved_mods = cached_mods
                        .or_else(|| enumerate_process_modules(pid).ok())
                        .unwrap_or_default();
                    let mods_slice =
                        (!resolved_mods.is_empty()).then_some(resolved_mods.as_slice());
                    enumerate_process_threads(pid, mods_slice, prev_sample.as_ref())
                })
                .await;

            let should_schedule_followup = this
                .update(cx, |app, cx| {
                    if app.inspector.threads_gen != req_gen {
                        return false;
                    }
                    match res {
                        Ok((threads, sample)) => {
                            app.inspector.threads = LoadState::Loaded(threads);
                            app.inspector.prev_thread_sample = Some(sample);
                        }
                        Err(e) => {
                            app.inspector.threads = map_sys_err(e);
                        }
                    }
                    cx.notify();
                    auto_followup
                        && !app.is_paused
                        && app.inspector.active_tab == InspectorTab::Threads
                })
                .unwrap_or(false);

            // Schedule a single 1-second delta pass so per-thread CPU% populates live automatically.
            if should_schedule_followup {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |app, cx| {
                    if app.inspector.threads_gen == req_gen
                        && app.inspector.active_tab == InspectorTab::Threads
                        && app.selected_process.is_some_and(|k| k.pid == pid)
                    {
                        app.load_inspector_threads(pid, false, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn load_inspector_modules(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_modules_gen();
        self.inspector.modules = LoadState::Loading;
        self.inspector.modules_sig_verifying = false;

        // Enumerate loaded modules only (populating any already-cached signatures); do NOT
        // automatically invoke `WinVerifyTrust` / `CryptCATAdmin` across 200+ DLLs on tab open,
        // which avoids pulling 10–15 MB of Windows `.cat` catalog index into Working Set until
        // the user explicitly clicks "Verify Signatures".
        cx.spawn(async move |this, cx| {
            let enum_res = cx
                .background_executor()
                .spawn(async move { enumerate_process_modules(pid) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.inspector.modules_gen != req_gen {
                    return;
                }
                match enum_res {
                    Ok(mods) => {
                        app.inspector.modules = LoadState::Loaded(mods);
                        app.inspector.modules_sig_verifying = false;
                    }
                    Err(e) => {
                        app.inspector.modules = map_sys_err(e);
                        app.inspector.modules_sig_verifying = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs on-demand Authenticode signature verification across all unverified loaded modules
    /// off the UI thread in small streaming batches.
    pub(crate) fn verify_inspector_module_signatures(&mut self, cx: &mut Context<Self>) {
        if self.inspector.modules_sig_verifying {
            return;
        }
        let pending_paths: Vec<(usize, PathBuf)> = match &self.inspector.modules {
            LoadState::Loaded(mods) => mods
                .iter()
                .enumerate()
                .filter(|(_, m)| matches!(m.signature, SignatureStatus::Pending))
                .map(|(i, m)| (i, m.path.clone()))
                .collect(),
            _ => return,
        };
        if pending_paths.is_empty() {
            return;
        }

        let req_gen = self.inspector.modules_gen;
        self.inspector.modules_sig_verifying = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (sig_tx, sig_rx) = flume::bounded::<Vec<(usize, SignatureStatus)>>(8);
            cx.background_executor()
                .spawn(async move {
                    let cache = global_signature_cache();
                    let mut batch = Vec::with_capacity(8);
                    for (idx, path) in pending_paths {
                        let status = cache.verify_or_cached(&path);
                        batch.push((idx, status));
                        if batch.len() >= 8 {
                            let to_send = std::mem::take(&mut batch);
                            if sig_tx.send(to_send).is_err() {
                                return;
                            }
                        }
                    }
                    if !batch.is_empty() {
                        let _ = sig_tx.send(batch);
                    }
                })
                .detach();

            while let Ok(batch) = sig_rx.recv_async().await {
                let keep_going = this
                    .update(cx, |app, cx| {
                        if app.inspector.modules_gen != req_gen {
                            return false;
                        }
                        if let LoadState::Loaded(ref mut mods) = app.inspector.modules {
                            for (idx, status) in batch {
                                if let Some(m) = mods.get_mut(idx) {
                                    m.signature = status;
                                }
                            }
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }

            let _ = this.update(cx, |app, cx| {
                if app.inspector.modules_gen == req_gen {
                    app.inspector.modules_sig_verifying = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn load_inspector_sockets(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_sockets_gen();
        self.inspector.sockets = LoadState::Loading;
        cx.spawn(async move |this, cx| {
            let sockets = cx
                .background_executor()
                .spawn(async move { enumerate_process_sockets(pid) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.inspector.sockets_gen != req_gen {
                    return;
                }
                app.inspector.sockets = LoadState::Loaded(sockets);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_inspector_handles(&mut self, pid: u32, cx: &mut Context<Self>) {
        let Some((req_gen, scan)) = self.inspector.begin_handle_scan() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(res) = cx
                .background_executor()
                .spawn(async move {
                    enumerate_process_handles_cancellable(pid, || scan.strong_count() == 0)
                })
                .await
                .transpose()
            else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if app.inspector.handles_gen != req_gen {
                    return;
                }
                app.inspector.handle_scan = None;
                app.inspector.handles = map_sys_result(res);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_inspector_memory(&mut self, pid: u32, cx: &mut Context<Self>) {
        let req_gen = self.inspector.next_memory_gen();
        self.inspector.memory_map = LoadState::Loading;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { inspect_memory_map(pid) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.inspector.memory_gen != req_gen {
                    return;
                }
                app.inspector.memory_map = map_sys_result(res);
                cx.notify();
            });
        })
        .detach();
    }

    /// Selects `pid` on the Processes tab, ensures its row is visible (clearing active search
    /// filter, expanding its group / tree ancestors, and scrolling it into view), and opens the
    /// Deep Process Inspector directly on the Handles tab.
    pub(crate) fn inspect_pid_handles(
        &mut self,
        pid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Pull latest snapshot if `pid` isn't in our current snapshot yet (e.g. just spawned).
        if !self.snapshot.processes.iter().any(|p| p.pid == pid) {
            self.snapshot = self.poller.snapshot();
        }

        // Validate that `pid` is still alive BEFORE mutating active tab / inspector / handles
        // state, so clicking Inspect on an already-exited locker never wipes the current view.
        let Some(proc_info) = self
            .snapshot
            .processes
            .iter()
            .find(|p| p.pid == pid)
            .cloned()
        else {
            let msg = format!(
                "{}: PID {pid}",
                tr(self.prefs.language).notif_process_exited
            );
            self.notify_error(msg, window, cx);
            return;
        };

        self.active_tab = ActiveTab::Processes;
        if self.prefs.less_details {
            self.prefs.less_details = false;
            self.prefs.save();
        }
        if !self.prefs.show_process_inspector {
            self.prefs.show_process_inspector = true;
            self.prefs.save();
        }
        self.inspector.active_tab = InspectorTab::Handles;
        // Refresh cached results, but reuse a running scan. A target change cancels
        // the old request in sync_inspector_for_selection.
        if !matches!(self.inspector.handles, LoadState::Loading) {
            self.inspector.handles = LoadState::Idle;
        }

        let key = proc_info.key();

        // Clear any active search filter so the inspected process is guaranteed visible.
        if !self.search_query.is_empty() {
            self.search_query = SharedString::default();
            self.port_search_cache = None;
            self.search_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }

        // Expand its canonical executable group in Grouped mode (matching `build_grouped_view`'s
        // `exe_path`-or-`name` key) and cancel any mid-collapse animation so child rows appear immediately.
        let group_key = process_group_key(&proc_info);
        self.expanded_groups.insert(group_key.clone());
        self.group_anims.remove(&group_key);

        // Expand any collapsed tree ancestors in Tree mode.
        let mut cursor_ppid = proc_info.parent_pid;
        let mut hops = 0usize;
        while cursor_ppid != 0 && hops < 64 {
            hops += 1;
            if let Some(parent) = self
                .snapshot
                .processes
                .iter()
                .find(|p| p.pid == cursor_ppid)
            {
                self.collapsed_tree_nodes.remove(&parent.key());
                if parent.parent_pid == cursor_ppid {
                    break;
                }
                cursor_ppid = parent.parent_pid;
            } else {
                break;
            }
        }

        self.pinned_anchor = None;
        self.projected_dirty = true;
        self.ensure_projected();

        let target = PinnedTarget::Process(key);
        let row_idx =
            find_target_row_index(&self.projected.rows, &self.snapshot.processes, &target);
        self.select_process_row(Some(key), Some(pid), None, row_idx, cx);
        if let Some(idx) = row_idx {
            self.scroll_handle
                .scroll_to_item(idx, gpui::ScrollStrategy::Center);
        }
        cx.notify();
    }

    // --- Thread Control Actions (off-UI) ---

    pub(super) fn run_thread_action<F>(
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
                .spawn(async move { action() })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = this.update(cx, |app, cx| match outcome {
                    Ok(ok_msg) => {
                        app.notify_info(ok_msg, window, cx);
                        app.refresh_active_inspector_tab(cx);
                    }
                    Err(err_msg) => {
                        app.notify_error(format!("{label}: {err_msg}"), window, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn action_suspend_thread(
        &mut self,
        tid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_thread_suspended;
        self.run_thread_action(
            format!("{} TID {tid}", s.insp_thread_suspend),
            move || {
                suspend_thread(tid)
                    .map(|_| format!("{ok_prefix}: TID {tid}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_resume_thread(
        &mut self,
        tid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_thread_resumed;
        self.run_thread_action(
            format!("{} TID {tid}", s.insp_thread_resume),
            move || {
                resume_thread(tid)
                    .map(|_| format!("{ok_prefix}: TID {tid}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    pub(crate) fn action_terminate_thread(
        &mut self,
        tid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = tr(self.prefs.language);
        let ok_prefix = s.notif_thread_terminated;
        self.run_thread_action(
            format!("{} TID {tid}", s.insp_thread_terminate),
            move || {
                terminate_thread(tid)
                    .map(|()| format!("{ok_prefix}: TID {tid}"))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    // --- "Who locks this file?" Dialog & Background Scanner ---

    pub(crate) fn open_file_lock_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let placeholder = tr(self.prefs.language).dlg_file_lock_placeholder;
        let path_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let state_entity = cx.new(|_| FileLockFinderState::default());
        self.active_file_lock_state = Some(state_entity.clone());
        let app_entity = cx.entity();
        let palette = self.palette.clone();
        let lang = self.prefs.language;

        let state_for_enter = state_entity.clone();
        self.file_lock_sub = Some(cx.subscribe_in(
            &path_input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let st = state_for_enter.read(cx);
                    if st.scanning || st.closed {
                        return;
                    }
                    let raw = input.read(cx).value().to_string();
                    this.run_file_lock_scan(raw, state_for_enter.clone(), window, cx);
                }
            },
        ));

        views::inspector::show_file_lock_dialog(
            app_entity,
            path_input.clone(),
            state_entity,
            palette,
            lang,
            window,
            cx,
        );
        path_input.update(cx, |inp, cx| inp.focus(window, cx));
        window.refresh();
    }

    /// Terminates (or safely restarts `explorer.exe`) a locking process off-UI and, ONLY if the
    /// termination succeeded and the File Lock dialog is still open, waits briefly for handles to
    /// release and re-runs the scan cleanly without racing the kill operation.
    pub(crate) fn kill_file_locker_and_rescan(
        &mut self,
        pid: u32,
        name: String,
        raw_path: String,
        state_entity: Entity<FileLockFinderState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_exp = is_windows_explorer(&name);
        let s = tr(self.prefs.language);
        let label = if is_exp {
            s.restart_explorer.to_string()
        } else {
            format!("{} {name}", s.end_task)
        };
        let ok_msg = if is_exp {
            s.notif_explorer_restarted.to_string()
        } else {
            format!("{}: {name} (PID {pid})", s.notif_terminated)
        };
        let window_handle = window.window_handle();
        let settle_delay = if is_exp {
            Duration::from_millis(600)
        } else {
            Duration::from_millis(200)
        };
        let use_service = self.service_connected;

        cx.spawn(async move |this, cx| {
            let (outcome, service_dropped): (Result<String, String>, bool) = cx
                .background_executor()
                .spawn(async move {
                    if is_exp {
                        (
                            restart_explorer(pid)
                                .map(|()| ok_msg)
                                .map_err(|e| e.to_string()),
                            false,
                        )
                    } else {
                        let (res, dropped) = retry_via_service(
                            use_service,
                            || kill_process(pid),
                            |client| client.terminate_process(pid, false),
                        );
                        (res.map(|()| ok_msg).map_err(|e| e.to_string()), dropped)
                    }
                })
                .await;

            let succeeded = cx
                .update_window(window_handle, |_, window, cx| {
                    let ok = outcome.is_ok();
                    let _ = this.update(cx, |app, cx| {
                        if service_dropped {
                            app.service_connected = false;
                            cx.notify();
                        }
                        match outcome {
                            Ok(msg) => {
                                app.poller.refresh_now();
                                app.notify_info(msg, window, cx);
                            }
                            Err(err) => {
                                app.notify_error(format!("{label}: {err}"), window, cx);
                            }
                        }
                    });
                    ok && !state_entity.read(cx).closed
                })
                .unwrap_or(false);

            if !succeeded {
                return;
            }

            cx.background_executor().timer(settle_delay).await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                if state_entity.read(cx).closed {
                    return;
                }
                let _ = this.update(cx, |app, cx| {
                    app.run_file_lock_scan(raw_path, state_entity, window, cx);
                });
            });
        })
        .detach();
    }

    pub(crate) fn run_file_lock_scan(
        &mut self,
        raw_path: String,
        state_entity: Entity<FileLockFinderState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if state_entity.read(cx).closed {
            return;
        }
        let trimmed = raw_path.trim().trim_matches('"').trim().to_string();
        if trimmed.is_empty() {
            state_entity.update(cx, |st, cx| {
                st.scan_gen = st.scan_gen.wrapping_add(1);
                st.scanning = false;
                st.results = None;
                st.error = Some(
                    tr(self.prefs.language)
                        .dlg_file_lock_placeholder
                        .to_string(),
                );
                cx.notify();
            });
            window.refresh();
            return;
        }

        let req_gen = state_entity.update(cx, |st, cx| {
            st.scan_gen = st.scan_gen.wrapping_add(1);
            st.scanning = true;
            st.error = None;
            cx.notify();
            st.scan_gen
        });
        window.refresh();

        let window_handle = window.window_handle();
        let path_buf = PathBuf::from(trimmed);
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { find_file_lockers(&path_buf) })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                state_entity.update(cx, |st, cx| {
                    if st.closed || st.scan_gen != req_gen {
                        return;
                    }
                    st.scanning = false;
                    match outcome {
                        Ok(list) => {
                            st.results = Some(list);
                            st.error = None;
                        }
                        Err(e) => {
                            st.results = None;
                            st.error = Some(e.to_string());
                        }
                    }
                    cx.notify();
                });
                let _ = this.update(cx, |_, cx| cx.notify());
                window.refresh();
            });
        })
        .detach();
    }

    pub(crate) fn inspect_selected_process(&mut self, cx: &mut Context<Self>) {
        if self.selected_process.is_none() {
            return;
        }
        if !self.prefs.show_process_inspector {
            self.prefs.show_process_inspector = true;
            self.prefs.save();
        }
        self.inspector_anim.animate_to(1.0, MOTION_DURATION_MS);
        self.sync_inspector_for_selection(cx);
        cx.notify();
    }
}

/// Converts a `sys_core::Result<T>` into a [`LoadState<T>`], distinguishing `AccessDenied`.
pub(crate) fn map_sys_result<T>(res: sys_core::Result<T>) -> LoadState<T> {
    match res {
        Ok(val) => LoadState::Loaded(val),
        Err(err) => map_sys_err(err),
    }
}

pub(crate) fn map_sys_err<T>(err: sys_core::SysError) -> LoadState<T> {
    if err.is_access_denied() {
        LoadState::AccessDenied
    } else {
        LoadState::Error(err.to_string())
    }
}
