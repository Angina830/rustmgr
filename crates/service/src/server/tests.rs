use super::pipe::*;
use super::test_imports::*;
use super::watchdog::*;
use super::*;
use std::path::PathBuf;
use sys_core::service_ipc::{ServiceClient, ServiceResponse};
use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

/// In-memory mock registry backend for deterministic watchdog unit tests (never touches HKLM).
pub(crate) struct MockIfeoBackend {
    current_debugger: Arc<Mutex<Option<String>>>,
    restore_count: Arc<AtomicU64>,
}

impl MockIfeoBackend {
    pub(crate) fn new(initial: Option<String>) -> Self {
        Self {
            current_debugger: Arc::new(Mutex::new(initial)),
            restore_count: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn current(&self) -> Option<String> {
        self.current_debugger.lock().clone()
    }

    pub(crate) fn restore_count(&self) -> u64 {
        self.restore_count.load(Ordering::SeqCst)
    }
}

struct MockLease {
    saved: Option<String>,
    restored: bool,
    target: Arc<Mutex<Option<String>>>,
    restore_count: Arc<AtomicU64>,
}

impl IfeoUnhookLease for MockLease {
    fn was_hooked(&self) -> bool {
        self.saved.is_some()
    }

    fn restore_now(&mut self) -> Result<()> {
        if !self.restored {
            if let Some(ref val) = self.saved {
                *self.target.lock() = Some(val.clone());
                self.restore_count.fetch_add(1, Ordering::SeqCst);
            }
            self.restored = true;
        }
        Ok(())
    }
}

impl Drop for MockLease {
    fn drop(&mut self) {
        let _ = self.restore_now();
    }
}

impl IfeoWatchdogBackend for MockIfeoBackend {
    fn acquire_unhook(&self) -> Result<Box<dyn IfeoUnhookLease>> {
        let saved = self.current_debugger.lock().take();
        let restored = saved.is_none();
        Ok(Box::new(MockLease {
            saved,
            restored,
            target: Arc::clone(&self.current_debugger),
            restore_count: Arc::clone(&self.restore_count),
        }))
    }
}

#[test]
fn watchdog_auto_restores_after_timeout_when_client_never_sends_end() {
    let initial = r#""C:\Program Files\rustmgr\rustmgr.exe" --ifeo-launched"#.to_string();
    let backend = Arc::new(MockIfeoBackend::new(Some(initial.clone())));
    let watchdog = IfeoWatchdog::with_backend_and_bounds(
        Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
        Duration::from_millis(20),
        Duration::from_millis(120),
    )
    .expect("watchdog starts");

    // Request 10 seconds -> must be clamped to max_window (120ms).
    let grant = watchdog
        .begin_unhook(Duration::from_secs(10))
        .expect("begin_unhook");
    assert!(grant.was_hooked);
    assert_ne!(grant.token, 0);
    assert_eq!(grant.expires_in_ms, 120);
    assert_eq!(
        backend.current(),
        None,
        "IFEO must be unhooked while lease is active"
    );
    assert!(watchdog.has_active_lease());

    // Wait for watchdog auto-restore (no `end_unhook` called — simulates crashed UI client).
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && backend.current().is_none() {
        thread::sleep(Duration::from_millis(15));
    }

    assert_eq!(
        backend.current().as_deref(),
        Some(initial.as_str()),
        "watchdog MUST automatically restore exact snapshotted Debugger value"
    );
    assert_eq!(backend.restore_count(), 1);
    assert!(!watchdog.has_active_lease());
}

#[test]
fn watchdog_restores_early_on_matching_token_and_ignores_stale_token() {
    let initial = r#""C:\Tools\rustmgr.exe" --ifeo-launched"#.to_string();
    let backend = Arc::new(MockIfeoBackend::new(Some(initial.clone())));
    let watchdog = IfeoWatchdog::with_backend_and_bounds(
        Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
        Duration::from_millis(20),
        Duration::from_secs(5),
    )
    .expect("watchdog starts");

    let g1 = watchdog
        .begin_unhook(Duration::from_secs(3))
        .expect("first begin");
    assert_eq!(backend.current(), None);

    // Overlapping begin issues fresh token while preserving the original saved Debugger.
    let g2 = watchdog
        .begin_unhook(Duration::from_secs(3))
        .expect("second begin");
    assert_ne!(g1.token, g2.token);
    assert_eq!(backend.current(), None);

    // Stale token g1 must NOT prematurely restore g2's active lease.
    assert!(!watchdog.end_unhook(g1.token).expect("stale end"));
    assert_eq!(backend.current(), None);
    assert!(watchdog.has_active_lease());

    // Matching token g2 restores immediately.
    assert!(watchdog.end_unhook(g2.token).expect("matching end"));
    assert_eq!(backend.current().as_deref(), Some(initial.as_str()));
    assert_eq!(backend.restore_count(), 1);
}

#[test]
fn watchdog_restores_immediately_on_shutdown() {
    let initial = r#""C:\Tools\rustmgr.exe" --ifeo-launched"#.to_string();
    let backend = Arc::new(MockIfeoBackend::new(Some(initial.clone())));
    let watchdog = IfeoWatchdog::with_backend_and_bounds(
        Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
        Duration::from_millis(20),
        Duration::from_secs(5),
    )
    .expect("watchdog starts");

    let grant = watchdog
        .begin_unhook(Duration::from_secs(5))
        .expect("begin_unhook");
    assert!(grant.was_hooked);
    assert_eq!(backend.current(), None);

    let start = Instant::now();
    watchdog.shutdown();
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "watchdog shutdown must complete well under 1s"
    );
    assert_eq!(backend.current().as_deref(), Some(initial.as_str()));
    assert_eq!(backend.restore_count(), 1);
}

#[test]
fn watchdog_noop_when_ifeo_is_disabled() {
    let backend = Arc::new(MockIfeoBackend::new(None));
    let watchdog = IfeoWatchdog::with_backend_and_bounds(
        Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
        Duration::from_millis(20),
        Duration::from_millis(500),
    )
    .expect("watchdog starts");

    let grant = watchdog
        .begin_unhook(Duration::from_millis(100))
        .expect("begin_unhook when disabled");
    assert!(!grant.was_hooked);
    assert_eq!(grant.token, 0);
    assert!(!watchdog.end_unhook(0).expect("end_unhook(0)"));
    assert_eq!(backend.restore_count(), 0);
}

#[test]
fn named_pipe_server_roundtrips_verified_client_and_stops_within_one_second() {
    let pid = std::process::id();
    let pipe_name = format!(r"\\.\pipe\rustmgr_svc_test_{pid}_roundtrip");
    let self_exe = std::env::current_exe().expect("current_exe");

    let backend = Arc::new(MockIfeoBackend::new(Some(
        r#""C:\App\rustmgr.exe" --ifeo-launched"#.to_string(),
    )));
    let watchdog = Arc::new(
        IfeoWatchdog::with_backend_and_bounds(
            Arc::clone(&backend) as Arc<dyn IfeoWatchdogBackend>,
            Duration::from_millis(20),
            Duration::from_secs(5),
        )
        .expect("watchdog"),
    );

    let server = ServiceServer::bind_with_watchdog(
        pipe_name.clone(),
        ClientPolicy::for_test_exe(self_exe),
        watchdog,
    )
    .expect("hardened pipe server must bind cleanly");

    let shutdown = ShutdownSignal::new().expect("shutdown signal");
    let server_shutdown = Arc::clone(&shutdown);
    let server_thread = thread::spawn(move || server.run(server_shutdown));

    let client = ServiceClient::with_pipe_and_timeouts(
        pipe_name,
        Duration::from_secs(2),
        Duration::from_secs(2),
    );

    // 1. Ping round-trip
    let (ver, svc_pid) = client
        .ping()
        .expect("Ping must succeed for verified client");
    assert_eq!(ver, env!("CARGO_PKG_VERSION"));
    assert_eq!(svc_pid, pid);

    // 2. Protected process rejection over live Named Pipe
    let err = client
        .terminate_process(4, false)
        .expect_err("terminating PID 4 must be rejected");
    assert!(err.is_access_denied());

    // 3. Escape-hatch begin -> shutdown auto-restores IFEO without client calling End!
    let (token, _expires) = client
        .begin_native_taskmgr_launch(5_000)
        .expect("begin_native_taskmgr_launch");
    assert_ne!(token, 0);
    assert_eq!(backend.current(), None);

    // Signal graceful stop -> must cancel overlapped ConnectNamedPipe and restore IFEO < 1s.
    let stop_start = Instant::now();
    shutdown.trigger();
    server_thread.join().expect("server thread exits cleanly");
    assert!(
        stop_start.elapsed() < Duration::from_secs(1),
        "service stop took too long: {:?}",
        stop_start.elapsed()
    );
    assert!(
        backend.current().is_some(),
        "active temporary IFEO unhook MUST be restored on server shutdown"
    );
}

#[test]
fn named_pipe_server_rejects_unauthorized_caller_executable() {
    let pid = std::process::id();
    let pipe_name = format!(r"\\.\pipe\rustmgr_svc_test_{pid}_reject");

    // Expect a sibling `rustmgr.exe` inside a directory where our test runner binary is NOT `rustmgr.exe`.
    let fake_service_exe = PathBuf::from(r"C:\Windows\System32\rustmgr-svc.exe");
    let policy = ClientPolicy::sibling_rustmgr(&fake_service_exe).expect("policy");
    let watchdog = Arc::new(
        IfeoWatchdog::with_backend_and_bounds(
            Arc::new(MockIfeoBackend::new(None)),
            Duration::from_millis(20),
            Duration::from_millis(500),
        )
        .expect("watchdog"),
    );

    let server =
        ServiceServer::bind_with_watchdog(pipe_name.clone(), policy, watchdog).expect("pipe binds");
    let shutdown = ShutdownSignal::new().expect("shutdown");
    let server_shutdown = Arc::clone(&shutdown);
    let server_thread = thread::spawn(move || server.run(server_shutdown));

    let client = ServiceClient::with_pipe_and_timeouts(
        pipe_name,
        Duration::from_secs(2),
        Duration::from_secs(2),
    );
    // Connecting from the test runner binary (not sibling `rustmgr.exe`) must fail immediately.
    let res = client.send(&ServiceRequest::Ping);
    assert!(
        !matches!(res, Ok(ServiceResponse::Pong { .. })),
        "unauthorized executable MUST NOT receive Pong, got {res:?}"
    );

    shutdown.trigger();
    server_thread.join().expect("server exits cleanly");
}

#[test]
fn named_pipe_first_instance_flag_blocks_squatting() {
    let pid = std::process::id();
    let pipe_name = format!(r"\\.\pipe\rustmgr_svc_test_{pid}_no_squat");
    let self_exe = std::env::current_exe().expect("current_exe");

    let make_wd = || {
        Arc::new(
            IfeoWatchdog::with_backend_and_bounds(
                Arc::new(MockIfeoBackend::new(None)),
                Duration::from_millis(20),
                Duration::from_millis(500),
            )
            .expect("watchdog"),
        )
    };

    let first = ServiceServer::bind_with_watchdog(
        pipe_name.clone(),
        ClientPolicy::for_test_exe(self_exe.clone()),
        make_wd(),
    )
    .expect("first pipe instance must bind cleanly");

    let second = ServiceServer::bind_with_watchdog(
        pipe_name,
        ClientPolicy::for_test_exe(self_exe),
        make_wd(),
    );
    // A duplicate `CreateNamedPipeW` on an existing name must always fail. The exact code
    // depends on `nMaxInstances` and the caller's token: when the instance limit (1) is
    // already reached Windows reports `ERROR_PIPE_BUSY` (231), which is what an elevated
    // Administrator (e.g. the `windows-latest` CI runner) observes, while
    // `FILE_FLAG_FIRST_PIPE_INSTANCE` collisions / DACL denials surface as
    // `ERROR_ACCESS_DENIED` (5) for a standard user.
    match second {
        Err(err) => assert!(
            err.is_access_denied()
                || matches!(
                    err,
                    SysError::Win32 { code, .. } if code == ERROR_PIPE_BUSY
                ),
            "expected AccessDenied or ERROR_PIPE_BUSY on duplicate pipe instance, got {err:?}"
        ),
        Ok(_) => {
            panic!("duplicate pipe instance MUST fail due to FILE_FLAG_FIRST_PIPE_INSTANCE")
        }
    }

    drop(first);
}
