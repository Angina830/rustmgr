//! IPC request dispatcher translating verified [`ServiceRequest`] messages into
//! privileged `sys-core` operations while enforcing zero-LPE invariants.

use std::sync::Arc;
use std::time::Duration;

use sys_core::ifeo::{disable_ifeo, enable_ifeo, query_ifeo_status};
use sys_core::inspector::{inspect_peb, inspect_token};
use sys_core::process::{
    kill_process, kill_process_tree, resume_process, set_efficiency_mode, set_priority,
    suspend_process,
};
use sys_core::service_ipc::{
    ERR_INTERNAL, ERR_PROTECTED_PROCESS, ElevatedProcessInspection, MAX_NATIVE_TASKMGR_WINDOW_MS,
    ServiceRequest, ServiceResponse, error_response_from_sys_error,
};
use tracing::{debug, info, warn};

use crate::security::{
    ClientPolicy, VerifiedClient, ensure_process_action_allowed, ensure_process_tree_action_allowed,
};
use crate::server::{IfeoWatchdog, MIN_UNHOOK_WINDOW_MS};

/// Dispatches verified IPC requests to `sys-core` and [`IfeoWatchdog`].
pub struct RequestHandler {
    service_version: String,
    service_pid: u32,
    client_policy: Arc<ClientPolicy>,
    watchdog: Arc<IfeoWatchdog>,
}

impl RequestHandler {
    /// Creates a new request dispatcher bound to `client_policy` and `watchdog`.
    #[must_use]
    pub fn new(client_policy: Arc<ClientPolicy>, watchdog: Arc<IfeoWatchdog>) -> Self {
        Self {
            service_version: env!("CARGO_PKG_VERSION").to_string(),
            service_pid: std::process::id(),
            client_policy,
            watchdog,
        }
    }

    /// Executes a single [`ServiceRequest`] from an already-verified client.
    pub fn handle(&self, request: ServiceRequest, client: &VerifiedClient) -> ServiceResponse {
        debug!(
            client_pid = client.pid,
            ?request,
            "dispatching service IPC request"
        );
        match request {
            ServiceRequest::Ping => ServiceResponse::Pong {
                version: self.service_version.clone(),
                service_pid: self.service_pid,
            },
            ServiceRequest::GetIfeoStatus => self.handle_get_ifeo_status(),
            ServiceRequest::EnableIfeo => self.handle_enable_ifeo(client),
            ServiceRequest::DisableIfeo { force } => self.handle_disable_ifeo(force, client),
            ServiceRequest::BeginNativeTaskmgrLaunch { max_window_ms } => {
                self.handle_begin_native_taskmgr_launch(max_window_ms, client)
            }
            ServiceRequest::EndNativeTaskmgrLaunch { token } => {
                self.handle_end_native_taskmgr_launch(token, client)
            }
            ServiceRequest::TerminateProcess { pid, tree } => {
                self.handle_terminate_process(pid, tree, client)
            }
            ServiceRequest::SuspendProcess { pid } => self.handle_suspend_process(pid, client),
            ServiceRequest::ResumeProcess { pid } => self.handle_resume_process(pid, client),
            ServiceRequest::SetPriority { pid, priority } => {
                self.handle_set_priority(pid, priority, client)
            }
            ServiceRequest::SetEcoQos { pid, enabled } => {
                self.handle_set_eco_qos(pid, enabled, client)
            }
            ServiceRequest::InspectProcess { pid } => self.handle_inspect_process(pid),
        }
    }

    fn handle_get_ifeo_status(&self) -> ServiceResponse {
        let exe = self
            .client_policy
            .canonical_expected_client_exe()
            .unwrap_or_else(|_| self.client_policy.expected_client_exe().to_path_buf());
        ServiceResponse::IfeoStatus(query_ifeo_status(&exe))
    }

    fn handle_enable_ifeo(&self, client: &VerifiedClient) -> ServiceResponse {
        // Security invariant: NEVER accept an executable path from the client.
        // Always register the canonical verified sibling `rustmgr.exe`.
        let sibling = match self.client_policy.canonical_expected_client_exe() {
            Ok(path) => path,
            Err(err) => return error_response_from_sys_error(&err),
        };

        // Ensure no pending temporary escape-hatch lease can later overwrite the new IFEO state.
        if let Err(err) = self.watchdog.restore_now_if_active() {
            warn!(error = %err, "failed to flush active escape-hatch lease before EnableIfeo");
        }

        match enable_ifeo(&sibling) {
            Ok(()) => {
                info!(
                    client_pid = client.pid,
                    target = %sibling.display(),
                    "enabled IFEO taskmgr.exe replacement for verified sibling rustmgr.exe"
                );
                ServiceResponse::Ok
            }
            Err(err) => error_response_from_sys_error(&err),
        }
    }

    fn handle_disable_ifeo(&self, force: bool, client: &VerifiedClient) -> ServiceResponse {
        // Restore any temporarily unhooked Debugger first so `disable_ifeo(only_if_matching)`
        // sees the true registered debugger and never leaves a dangling watchdog restore.
        if let Err(err) = self.watchdog.restore_now_if_active() {
            warn!(error = %err, "failed to flush active escape-hatch lease before DisableIfeo");
        }

        let only_if_matching = if force {
            None
        } else {
            let sibling = self
                .client_policy
                .canonical_expected_client_exe()
                .unwrap_or_else(|_| self.client_policy.expected_client_exe().to_path_buf());
            Some(sibling)
        };

        match disable_ifeo(only_if_matching.as_deref()) {
            Ok(removed) => {
                info!(
                    client_pid = client.pid,
                    force, removed, "processed DisableIfeo request"
                );
                ServiceResponse::Ok
            }
            Err(err) => error_response_from_sys_error(&err),
        }
    }

    fn handle_begin_native_taskmgr_launch(
        &self,
        max_window_ms: u32,
        client: &VerifiedClient,
    ) -> ServiceResponse {
        let clamped_ms = max_window_ms.clamp(MIN_UNHOOK_WINDOW_MS, MAX_NATIVE_TASKMGR_WINDOW_MS);
        let duration = Duration::from_millis(u64::from(clamped_ms));
        match self.watchdog.begin_unhook(duration) {
            Ok(lease) => {
                info!(
                    client_pid = client.pid,
                    token = lease.token,
                    expires_in_ms = lease.expires_in_ms,
                    was_hooked = lease.was_hooked,
                    "granted bounded temporary IFEO unhook window for native Task Manager"
                );
                ServiceResponse::NativeLaunchWindow {
                    token: lease.token,
                    expires_in_ms: lease.expires_in_ms,
                }
            }
            Err(err) => error_response_from_sys_error(&err),
        }
    }

    fn handle_end_native_taskmgr_launch(
        &self,
        token: u64,
        client: &VerifiedClient,
    ) -> ServiceResponse {
        match self.watchdog.end_unhook(token) {
            Ok(restored) => {
                info!(
                    client_pid = client.pid,
                    token, restored, "completed EndNativeTaskmgrLaunch request"
                );
                ServiceResponse::Ok
            }
            Err(err) => error_response_from_sys_error(&err),
        }
    }

    fn handle_terminate_process(
        &self,
        pid: u32,
        tree: bool,
        client: &VerifiedClient,
    ) -> ServiceResponse {
        let guard_res = if tree {
            ensure_process_tree_action_allowed(pid)
        } else {
            ensure_process_action_allowed(pid)
        };
        if let Err(reason) = guard_res {
            warn!(client_pid = client.pid, target_pid = pid, tree, %reason, "blocked protected process termination");
            return ServiceResponse::Error {
                code: ERR_PROTECTED_PROCESS.to_string(),
                message: reason,
            };
        }

        if tree {
            match kill_process_tree(pid) {
                Ok(report) => {
                    if let Some((_, root_err)) = report
                        .failed
                        .iter()
                        .find(|(failed_pid, _)| *failed_pid == pid)
                    {
                        return ServiceResponse::Error {
                            code: ERR_INTERNAL.to_string(),
                            message: format!("failed to terminate root PID {pid}: {root_err}"),
                        };
                    }
                    if report.terminated.is_empty() && !report.failed.is_empty() {
                        let summary = report
                            .failed
                            .iter()
                            .map(|(p, e)| format!("PID {p}: {e}"))
                            .collect::<Vec<_>>()
                            .join("; ");
                        return ServiceResponse::Error {
                            code: ERR_INTERNAL.to_string(),
                            message: summary,
                        };
                    }
                    ServiceResponse::Ok
                }
                Err(err) => error_response_from_sys_error(&err),
            }
        } else {
            match kill_process(pid) {
                Ok(()) => ServiceResponse::Ok,
                Err(err) => error_response_from_sys_error(&err),
            }
        }
    }

    fn handle_suspend_process(&self, pid: u32, client: &VerifiedClient) -> ServiceResponse {
        if let Err(reason) = ensure_process_action_allowed(pid) {
            warn!(client_pid = client.pid, target_pid = pid, %reason, "blocked protected process suspend");
            return ServiceResponse::Error {
                code: ERR_PROTECTED_PROCESS.to_string(),
                message: reason,
            };
        }
        match suspend_process(pid) {
            Ok(()) => ServiceResponse::Ok,
            Err(err) => error_response_from_sys_error(&err),
        }
    }

    fn handle_resume_process(&self, pid: u32, client: &VerifiedClient) -> ServiceResponse {
        if let Err(reason) = ensure_process_action_allowed(pid) {
            warn!(client_pid = client.pid, target_pid = pid, %reason, "blocked protected process resume");
            return ServiceResponse::Error {
                code: ERR_PROTECTED_PROCESS.to_string(),
                message: reason,
            };
        }
        match resume_process(pid) {
            Ok(()) => ServiceResponse::Ok,
            Err(err) => error_response_from_sys_error(&err),
        }
    }

    fn handle_set_priority(
        &self,
        pid: u32,
        priority: sys_core::process::ProcessPriority,
        client: &VerifiedClient,
    ) -> ServiceResponse {
        if let Err(reason) = ensure_process_action_allowed(pid) {
            warn!(client_pid = client.pid, target_pid = pid, %reason, "blocked protected process priority change");
            return ServiceResponse::Error {
                code: ERR_PROTECTED_PROCESS.to_string(),
                message: reason,
            };
        }
        match set_priority(pid, priority) {
            Ok(()) => ServiceResponse::Ok,
            Err(err) => error_response_from_sys_error(&err),
        }
    }

    fn handle_set_eco_qos(
        &self,
        pid: u32,
        enabled: bool,
        client: &VerifiedClient,
    ) -> ServiceResponse {
        if let Err(reason) = ensure_process_action_allowed(pid) {
            warn!(client_pid = client.pid, target_pid = pid, %reason, "blocked protected process EcoQoS change");
            return ServiceResponse::Error {
                code: ERR_PROTECTED_PROCESS.to_string(),
                message: reason,
            };
        }
        match set_efficiency_mode(pid, enabled) {
            Ok(()) => ServiceResponse::Ok,
            Err(err) => error_response_from_sys_error(&err),
        }
    }

    fn handle_inspect_process(&self, pid: u32) -> ServiceResponse {
        let (peb, peb_error) = match inspect_peb(pid) {
            Ok(info) => (Some(info), None),
            Err(err) => (None, Some(err.to_string())),
        };
        let (token, token_error) = match inspect_token(pid) {
            Ok(info) => (Some(info), None),
            Err(err) => (None, Some(err.to_string())),
        };
        ServiceResponse::ProcessInspection(Box::new(ElevatedProcessInspection {
            peb,
            token,
            peb_error,
            token_error,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::tests::MockIfeoBackend;
    use sys_core::process::ProcessPriority;

    fn make_test_handler() -> (RequestHandler, VerifiedClient) {
        let exe = std::env::current_exe().expect("current_exe");
        let policy = Arc::new(ClientPolicy::for_test_exe(exe.clone()));
        let backend = Arc::new(MockIfeoBackend::new(Some(
            r#""C:\Program Files\rustmgr\rustmgr.exe" --ifeo-launched"#.to_string(),
        )));
        let watchdog = Arc::new(
            IfeoWatchdog::with_backend_and_bounds(
                backend,
                Duration::from_millis(20),
                Duration::from_millis(500),
            )
            .expect("watchdog must start"),
        );
        let client = VerifiedClient {
            pid: std::process::id(),
            image_path: exe,
            integrity_rid: 0x2000,
        };
        (RequestHandler::new(policy, watchdog), client)
    }

    #[test]
    fn ping_returns_version_and_current_pid() {
        let (handler, client) = make_test_handler();
        let resp = handler.handle(ServiceRequest::Ping, &client);
        assert_eq!(
            resp,
            ServiceResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
                service_pid: std::process::id(),
            }
        );
    }

    #[test]
    fn protected_processes_are_refused_for_every_mutating_action() {
        let (handler, client) = make_test_handler();
        let self_pid = std::process::id();
        for target_pid in [0, 4, self_pid] {
            for req in [
                ServiceRequest::TerminateProcess {
                    pid: target_pid,
                    tree: false,
                },
                ServiceRequest::TerminateProcess {
                    pid: target_pid,
                    tree: true,
                },
                ServiceRequest::SuspendProcess { pid: target_pid },
                ServiceRequest::ResumeProcess { pid: target_pid },
                ServiceRequest::SetPriority {
                    pid: target_pid,
                    priority: ProcessPriority::Idle,
                },
                ServiceRequest::SetEcoQos {
                    pid: target_pid,
                    enabled: true,
                },
            ] {
                match handler.handle(req, &client) {
                    ServiceResponse::Error { code, .. } => {
                        assert_eq!(code, ERR_PROTECTED_PROCESS);
                    }
                    other => {
                        panic!("expected ERR_PROTECTED_PROCESS for PID {target_pid}, got {other:?}")
                    }
                }
            }
        }
    }

    #[test]
    fn inspect_process_succeeds_for_self_and_degrades_gracefully_for_pid_4() {
        let (handler, client) = make_test_handler();
        match handler.handle(
            ServiceRequest::InspectProcess {
                pid: std::process::id(),
            },
            &client,
        ) {
            ServiceResponse::ProcessInspection(info) => {
                assert!(info.peb.is_some(), "own PEB should inspect cleanly");
                assert!(info.token.is_some(), "own token should inspect cleanly");
            }
            other => panic!("expected ProcessInspection, got {other:?}"),
        }

        match handler.handle(ServiceRequest::InspectProcess { pid: 4 }, &client) {
            ServiceResponse::ProcessInspection(info) => {
                assert!(info.peb.is_none());
                assert!(info.peb_error.is_some());
            }
            other => panic!("expected ProcessInspection for PID 4, got {other:?}"),
        }
    }

    #[test]
    fn native_launch_window_clamps_duration_and_restores_on_end() {
        let (handler, client) = make_test_handler();
        let token = match handler.handle(
            ServiceRequest::BeginNativeTaskmgrLaunch {
                max_window_ms: 999_999,
            },
            &client,
        ) {
            ServiceResponse::NativeLaunchWindow {
                token,
                expires_in_ms,
            } => {
                assert_ne!(token, 0);
                assert!(
                    expires_in_ms <= 500,
                    "watchdog max bound must clamp client request"
                );
                token
            }
            other => panic!("expected NativeLaunchWindow, got {other:?}"),
        };

        let end = handler.handle(ServiceRequest::EndNativeTaskmgrLaunch { token }, &client);
        assert_eq!(end, ServiceResponse::Ok);
    }
}
