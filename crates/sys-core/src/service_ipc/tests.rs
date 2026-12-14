use super::client::*;
use super::protocol::*;
use super::scm::*;
use super::test_imports::*;
use super::*;
use crate::inspector::{ElevationType, IntegrityLevel, TokenPrivilege};
use std::io::Cursor;

#[test]
fn frame_roundtrips_all_service_request_variants() {
    let requests = vec![
        ServiceRequest::Ping,
        ServiceRequest::GetIfeoStatus,
        ServiceRequest::EnableIfeo,
        ServiceRequest::DisableIfeo { force: false },
        ServiceRequest::DisableIfeo { force: true },
        ServiceRequest::BeginNativeTaskmgrLaunch {
            max_window_ms: 3_000,
        },
        ServiceRequest::EndNativeTaskmgrLaunch { token: 42 },
        ServiceRequest::TerminateProcess {
            pid: 1234,
            tree: false,
        },
        ServiceRequest::TerminateProcess {
            pid: 5678,
            tree: true,
        },
        ServiceRequest::SuspendProcess { pid: 1000 },
        ServiceRequest::ResumeProcess { pid: 1000 },
        ServiceRequest::SetPriority {
            pid: 2048,
            priority: ProcessPriority::High,
        },
        ServiceRequest::SetEcoQos {
            pid: 2048,
            enabled: true,
        },
        ServiceRequest::InspectProcess { pid: 4096 },
    ];

    for req in requests {
        let mut wire = Vec::new();
        write_frame(&mut wire, &req).expect("write_frame must succeed");
        let mut cursor = Cursor::new(wire);
        let decoded: ServiceRequest =
            read_frame(&mut cursor).expect("read_frame must decode request");
        assert_eq!(decoded, req);
    }
}

#[test]
fn frame_roundtrips_all_service_response_variants() {
    let peb = PebInfo {
        is_wow64: false,
        command_line: Some(r#""C:\Program Files\App\app.exe" --flag"#.to_string()),
        current_directory: Some(r"C:\Program Files\App".to_string()),
        image_path: Some(r"C:\Program Files\App\app.exe".to_string()),
        environment: vec![("PATH".to_string(), r"C:\Windows".to_string())],
    };
    let token = TokenInfo {
        user_name: Some(r"NT AUTHORITY\SYSTEM".to_string()),
        user_sid: Some("S-1-5-18".to_string()),
        integrity_level: IntegrityLevel::System,
        integrity_rid: Some(0x4000),
        is_elevated: true,
        elevation_type: ElevationType::Default,
        is_app_container: false,
        app_container_sid: None,
        session_id: Some(0),
        privileges: vec![TokenPrivilege {
            name: "SeDebugPrivilege".to_string(),
            enabled: true,
            enabled_by_default: true,
            removed: false,
        }],
    };

    let responses = vec![
        ServiceResponse::Pong {
            version: env!("CARGO_PKG_VERSION").to_string(),
            service_pid: 4242,
        },
        ServiceResponse::IfeoStatus(IfeoStatus::Disabled),
        ServiceResponse::IfeoStatus(IfeoStatus::EnabledSelf {
            debugger: r#""C:\rustmgr\rustmgr.exe" --ifeo-launched"#.to_string(),
        }),
        ServiceResponse::IfeoStatus(IfeoStatus::EnabledOther {
            debugger: r"C:\Tools\procexp64.exe".to_string(),
        }),
        ServiceResponse::IfeoStatus(IfeoStatus::Error("access denied".to_string())),
        ServiceResponse::Ok,
        ServiceResponse::Error {
            code: ERR_PROTECTED_PROCESS.to_string(),
            message: "cannot terminate lsass.exe".to_string(),
        },
        ServiceResponse::ProcessInspection(Box::new(ElevatedProcessInspection {
            peb: Some(peb),
            token: Some(token),
            peb_error: None,
            token_error: None,
        })),
        ServiceResponse::NativeLaunchWindow {
            token: 99,
            expires_in_ms: 5_000,
        },
    ];

    for resp in responses {
        let mut wire = Vec::new();
        write_frame(&mut wire, &resp).expect("write_frame must succeed");
        let mut cursor = Cursor::new(wire);
        let decoded: ServiceResponse =
            read_frame(&mut cursor).expect("read_frame must decode response");
        assert_eq!(decoded, resp);
    }
}

#[test]
fn rejects_empty_and_oversized_frames_before_allocating() {
    // 0-byte header must be rejected.
    let zero_hdr = 0u32.to_le_bytes();
    assert!(decode_frame_length(zero_hdr).is_err());
    let mut cursor = Cursor::new(zero_hdr.to_vec());
    assert!(read_frame::<_, ServiceRequest>(&mut cursor).is_err());

    // MAX_FRAME_BYTES + 1 header must be rejected without attempting allocation.
    let too_big_len = (MAX_FRAME_BYTES as u32) + 1;
    let big_hdr = too_big_len.to_le_bytes();
    assert!(decode_frame_length(big_hdr).is_err());
    let mut cursor = Cursor::new(big_hdr.to_vec());
    assert!(read_frame::<_, ServiceRequest>(&mut cursor).is_err());

    // Extreme u32::MAX header must be rejected immediately.
    let huge_hdr = u32::MAX.to_le_bytes();
    assert!(decode_frame_length(huge_hdr).is_err());

    // Oversized serialize payload must be rejected by `encode_frame` / `write_frame`.
    let oversized = ServiceResponse::Error {
        code: ERR_INTERNAL.to_string(),
        message: "x".repeat(MAX_FRAME_BYTES + 16),
    };
    assert!(encode_frame(&oversized).is_err());
    let mut sink = Vec::new();
    assert!(write_frame(&mut sink, &oversized).is_err());
    assert!(sink.is_empty());
}

#[test]
fn computes_sibling_helper_service_exe_path_cleanly() {
    assert_eq!(
        helper_service_exe_path(Path::new(r"C:\Program Files\rustmgr\rustmgr.exe")),
        Some(PathBuf::from(r"C:\Program Files\rustmgr\rustmgr-svc.exe"))
    );
    assert_eq!(
        helper_service_exe_path(Path::new(r"\\?\C:\Tools\Папка\rustmgr.exe")),
        Some(PathBuf::from(r"C:\Tools\Папка\rustmgr-svc.exe"))
    );
    assert_eq!(
        helper_service_exe_path(Path::new(r"\\?\UNC\server\share\rustmgr.exe")),
        Some(PathBuf::from(r"\\server\share\rustmgr-svc.exe"))
    );
    assert_eq!(helper_service_exe_path(Path::new("rustmgr.exe")), None);
    assert_eq!(helper_service_exe_path(Path::new("")), None);
}

#[test]
fn maps_service_error_codes_roundtrip() {
    let resp = error_response_from_sys_error(&SysError::AccessDenied {
        context: "OpenProcess".to_string(),
    });
    assert!(matches!(
        resp,
        ServiceResponse::Error { ref code, .. } if code == ERR_ACCESS_DENIED
    ));
    assert!(sys_error_from_response(ERR_ACCESS_DENIED, "denied").is_access_denied());
    assert!(sys_error_from_response(ERR_PROTECTED_PROCESS, "lsass").is_access_denied());
    assert!(sys_error_from_response(ERR_NOT_FOUND, "missing").is_not_found());
    assert!(matches!(
        sys_error_from_response(ERR_TIMEOUT, "slow"),
        SysError::Timeout { .. }
    ));
}

#[test]
fn live_readonly_query_service_info_and_nonexistent_pipe_fail_fast() {
    let current_exe = std::env::current_exe().expect("current_exe");
    let info = query_service_info(&current_exe);
    assert!(info.binary_path.is_some());
    // Should cleanly return NotInstalled / Stopped / Running without panicking or mutating SCM.
    let _ = info.state;

    // Connecting to a non-existent pipe must fail immediately (well under timeout).
    let bogus_pipe = format!(r"\\.\pipe\rustmgr_nonexistent_test_{}", std::process::id());
    let client = ServiceClient::with_pipe_name(bogus_pipe);
    let started = Instant::now();
    let err = client.ping().expect_err("non-existent pipe must error");
    assert!(err.is_not_found(), "expected NotFound, got {err:?}");
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "non-existent pipe should fail fast, took {:?}",
        started.elapsed()
    );
}

#[test]
fn overlapped_pipe_client_roundtrips_and_enforces_timeout() {
    use windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    // 1. Live Ping roundtrip over a real byte-mode Named Pipe.
    let pipe_name = format!(r"\\.\pipe\rustmgr_svc_rt_test_{}", std::process::id());
    let wide_pipe = to_wide_null(&pipe_name);
    // SAFETY: Valid NUL-terminated pipe path for local test instance.
    let raw_server = unsafe {
        CreateNamedPipeW(
            wide_pipe.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65_536,
            65_536,
            0,
            null(),
        )
    };
    let server_pipe = OwnedHandle::new(raw_server).expect("test named pipe must create");

    let server_thread = std::thread::spawn(move || {
        // SAFETY: Valid owned server pipe handle.
        let connected = unsafe { ConnectNamedPipe(server_pipe.raw(), null_mut()) };
        if connected == 0 {
            let err = unsafe { GetLastError() };
            assert_eq!(
                err, ERROR_PIPE_CONNECTED,
                "unexpected ConnectNamedPipe error {err}"
            );
        }

        let mut hdr = [0u8; 4];
        let mut got = 0u32;
        // SAFETY: Synchronous server read of 4-byte length prefix.
        assert_ne!(
            unsafe { ReadFile(server_pipe.raw(), hdr.as_mut_ptr(), 4, &mut got, null_mut()) },
            0
        );
        assert_eq!(got, 4);
        let len = decode_frame_length(hdr).expect("valid request header");
        let mut body = vec![0u8; len];
        // SAFETY: Synchronous server read of JSON payload.
        assert_ne!(
            unsafe {
                ReadFile(
                    server_pipe.raw(),
                    body.as_mut_ptr(),
                    len as u32,
                    &mut got,
                    null_mut(),
                )
            },
            0
        );
        let req: ServiceRequest = decode_frame_payload(&body[..got as usize]).expect("decode");
        assert_eq!(req, ServiceRequest::Ping);

        let resp = ServiceResponse::Pong {
            version: "test-1.0".to_string(),
            service_pid: 7777,
        };
        let wire = encode_frame(&resp).expect("encode response");
        let mut written = 0u32;
        // SAFETY: Synchronous server write of framed response.
        assert_ne!(
            unsafe {
                WriteFile(
                    server_pipe.raw(),
                    wire.as_ptr(),
                    wire.len() as u32,
                    &mut written,
                    null_mut(),
                )
            },
            0
        );
        assert_eq!(written as usize, wire.len());
        unsafe {
            FlushFileBuffers(server_pipe.raw());
            DisconnectNamedPipe(server_pipe.raw());
        }
    });

    let client = ServiceClient::with_pipe_name(&pipe_name);
    let (ver, pid) = client.ping().expect("Ping over test pipe must succeed");
    assert_eq!(ver, "test-1.0");
    assert_eq!(pid, 7777);
    server_thread
        .join()
        .expect("server thread must exit cleanly");

    // 2. Stalled server must trigger overlapped timeout + CancelIoEx without hanging.
    let stall_pipe_name = format!(r"\\.\pipe\rustmgr_svc_stall_test_{}", std::process::id());
    let wide_stall = to_wide_null(&stall_pipe_name);
    // SAFETY: Valid NUL-terminated pipe path for local stall test instance.
    let raw_stall = unsafe {
        CreateNamedPipeW(
            wide_stall.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            null(),
        )
    };
    let stall_pipe = OwnedHandle::new(raw_stall).expect("stall test pipe must create");
    let (done_tx, done_rx) = crossbeam_channel::bounded::<()>(1);

    let stall_thread = std::thread::spawn(move || {
        // SAFETY: Valid owned pipe handle.
        let _ = unsafe { ConnectNamedPipe(stall_pipe.raw(), null_mut()) };
        // Hold pipe open without writing until client times out and signals release.
        let _ = done_rx.recv_timeout(Duration::from_secs(3));
        unsafe {
            DisconnectNamedPipe(stall_pipe.raw());
        }
    });

    let fast_client = ServiceClient::with_pipe_and_timeouts(
        &stall_pipe_name,
        Duration::from_millis(300),
        Duration::from_millis(120),
    );
    let started = Instant::now();
    let err = fast_client
        .ping()
        .expect_err("stalled server must time out");
    let _ = done_tx.send(());
    stall_thread.join().expect("stall thread must exit cleanly");
    assert!(
        matches!(err, SysError::Timeout { .. }),
        "expected Timeout, got {err:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout must stay tightly bounded, took {:?}",
        started.elapsed()
    );
}
