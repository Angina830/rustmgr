use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::time::Duration;

use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
    DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetSecurityDescriptorDacl,
    LABEL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;

use crate::win32::handle::OwnedLocalAlloc;
use crate::win32::strings::from_wide_ptr;

use super::pipe::*;
use super::security::*;
use super::*;

/// Extracts canonical `S-1-...` SID strings from every `ACCESS_ALLOWED_ACE` in `dacl`.
fn dacl_allowed_sid_strings(dacl: *const ACL) -> Vec<String> {
    if dacl.is_null() {
        return Vec::new();
    }
    let mut size_info = ACL_SIZE_INFORMATION {
        AceCount: 0,
        AclBytesInUse: 0,
        AclBytesFree: 0,
    };
    // SAFETY: `dacl` is a valid Win32 ACL owned by the caller's security descriptor.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            (&mut size_info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        return Vec::new();
    }
    let mut sids = Vec::with_capacity(size_info.AceCount as usize);
    for idx in 0..size_info.AceCount {
        let mut ace_ptr: *mut c_void = null_mut();
        // SAFETY: `idx < size_info.AceCount` and `dacl` is a valid Win32 ACL.
        if unsafe { GetAce(dacl, idx, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
            continue;
        }
        // SAFETY: Every Win32 ACE begins with an `ACE_HEADER`.
        let header = unsafe { &*(ace_ptr.cast::<ACE_HEADER>()) };
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE as u8 {
            continue;
        }
        // SAFETY: `AceType == ACCESS_ALLOWED_ACE_TYPE`, so `ace_ptr` points to an
        // `ACCESS_ALLOWED_ACE` whose `SidStart` field begins the embedded binary `SID`.
        let ace = ace_ptr.cast::<ACCESS_ALLOWED_ACE>();
        let sid_ptr = unsafe { std::ptr::addr_of!((*ace).SidStart).cast::<c_void>() };
        let mut wide_sid: *mut u16 = null_mut();
        // SAFETY: `sid_ptr` points to a valid binary Win32 `SID` embedded in the ACE.
        if unsafe { ConvertSidToStringSidW(sid_ptr.cast_mut(), &mut wide_sid) } != 0
            && let Some(_guard) = OwnedLocalAlloc::new(wide_sid.cast::<c_void>())
        {
            // SAFETY: `wide_sid` is a NUL-terminated UTF-16 string allocated by Windows.
            let s = unsafe { from_wide_ptr(wide_sid) };
            if !s.is_empty() {
                sids.push(s);
            }
        }
    }
    sids
}

#[test]
fn primary_receives_forwarded_command_and_shuts_down_cleanly() {
    let pid = std::process::id();
    let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_1");
    let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_1");

    let primary = match SingleInstanceGuard::acquire_or_forward_named(
        &mutex,
        &pipe,
        IpcCommand::Activate { args: vec![] },
    )
    .expect("primary acquisition must succeed")
    {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::ForwardedToExisting => {
            panic!("expected Primary outcome for fresh test mutex")
        }
    };

    let expected = IpcCommand::Activate {
        args: vec!["--tab=performance".to_string()],
    };
    let secondary = SingleInstanceGuard::acquire_or_forward_named(&mutex, &pipe, expected.clone())
        .expect("secondary forward must succeed");
    assert!(matches!(
        secondary,
        SingleInstanceOutcome::ForwardedToExisting
    ));

    let received = primary
        .commands()
        .recv_timeout(Duration::from_secs(2))
        .expect("primary must receive forwarded command");
    assert_eq!(received, expected);

    // Dropping primary must join the listener thread without hanging.
    drop(primary);
}

#[test]
fn rejects_empty_names() {
    let res = SingleInstanceGuard::acquire_or_forward_named(
        "",
        r"\\.\pipe\x",
        IpcCommand::LaunchNativeTaskmgr,
    );
    assert!(res.is_err());

    let res_handoff = SingleInstanceGuard::acquire_with_handoff_named(
        r"Local\x",
        "",
        IpcCommand::LaunchNativeTaskmgr,
        Duration::from_millis(50),
    );
    assert!(res_handoff.is_err());
}

#[test]
fn handoff_waits_for_departing_primary_and_takes_over_cleanly() {
    let pid = std::process::id();
    let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_handoff_ok");
    let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_handoff_ok");

    let old_primary = match SingleInstanceGuard::acquire_or_forward_named(
        &mutex,
        &pipe,
        IpcCommand::Activate { args: vec![] },
    )
    .expect("initial primary must acquire")
    {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::ForwardedToExisting => panic!("expected initial Primary"),
    };

    // Simulate the non-elevated primary releasing its guard shortly after spawning the
    // elevated replacement process.
    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        drop(old_primary);
    });

    let new_primary = match SingleInstanceGuard::acquire_with_handoff_named(
        &mutex,
        &pipe,
        IpcCommand::Activate {
            args: vec!["--tab=services".to_string()],
        },
        Duration::from_secs(3),
    )
    .expect("handoff acquisition must succeed")
    {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::ForwardedToExisting => {
            panic!("expected elevated replacement to take over Primary after handoff")
        }
    };

    releaser.join().expect("releaser thread must finish");

    // Verify the new primary actively accepts forwarded IPC commands.
    let expected = IpcCommand::Activate {
        args: vec!["--tab=details".to_string()],
    };
    let third = SingleInstanceGuard::acquire_or_forward_named(&mutex, &pipe, expected.clone())
        .expect("forwarding to replacement primary must succeed");
    assert!(matches!(third, SingleInstanceOutcome::ForwardedToExisting));
    let received = new_primary
        .commands()
        .recv_timeout(Duration::from_secs(2))
        .expect("replacement primary must receive forwarded command");
    assert_eq!(received, expected);

    drop(new_primary);
}

#[test]
fn handoff_forwards_when_primary_stays_alive_past_timeout() {
    let pid = std::process::id();
    let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_handoff_timeout");
    let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_handoff_timeout");

    let primary = match SingleInstanceGuard::acquire_or_forward_named(
        &mutex,
        &pipe,
        IpcCommand::Activate { args: vec![] },
    )
    .expect("primary must acquire")
    {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::ForwardedToExisting => panic!("expected Primary"),
    };

    let expected = IpcCommand::Activate {
        args: vec!["--elevated-handoff".to_string()],
    };
    let outcome = SingleInstanceGuard::acquire_with_handoff_named(
        &mutex,
        &pipe,
        expected.clone(),
        Duration::from_millis(90),
    )
    .expect("handoff fallback forward must succeed");
    assert!(matches!(
        outcome,
        SingleInstanceOutcome::ForwardedToExisting
    ));

    let received = primary
        .commands()
        .recv_timeout(Duration::from_secs(2))
        .expect("existing primary must receive fallback Activate command");
    assert_eq!(received, expected);

    drop(primary);
}

#[test]
fn concurrent_secondary_burst_forwards_every_command_without_pipe_race() {
    let pid = std::process::id();
    let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_burst");
    let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_burst");

    let primary = match SingleInstanceGuard::acquire_or_forward_named(
        &mutex,
        &pipe,
        IpcCommand::Activate { args: vec![] },
    )
    .expect("primary must acquire")
    {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::ForwardedToExisting => panic!("expected Primary"),
    };

    const CLIENT_COUNT: usize = 12;
    let barrier = Arc::new(std::sync::Barrier::new(CLIENT_COUNT));
    let mut handles = Vec::with_capacity(CLIENT_COUNT);
    for i in 0..CLIENT_COUNT {
        let m = mutex.clone();
        let p = pipe.clone();
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            b.wait();
            let outcome = SingleInstanceGuard::acquire_or_forward_named(
                &m,
                &p,
                IpcCommand::Custom(format!("burst-{i}")),
            )
            .expect("concurrent secondary forward must never fail");
            assert!(matches!(
                outcome,
                SingleInstanceOutcome::ForwardedToExisting
            ));
        }));
    }

    for h in handles {
        h.join().expect("client thread must succeed");
    }

    let mut received = std::collections::HashSet::new();
    for _ in 0..CLIENT_COUNT {
        let cmd = primary
            .commands()
            .recv_timeout(Duration::from_secs(3))
            .expect("primary must receive every concurrent command");
        if let IpcCommand::Custom(tag) = cmd {
            received.insert(tag);
        }
    }
    assert_eq!(received.len(), CLIENT_COUNT);
    drop(primary);
}

#[test]
fn large_ipc_message_over_4kib_transfers_without_truncation() {
    let pid = std::process::id();
    let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_large");
    let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_large");

    let primary = match SingleInstanceGuard::acquire_or_forward_named(
        &mutex,
        &pipe,
        IpcCommand::Activate { args: vec![] },
    )
    .expect("primary must acquire")
    {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::ForwardedToExisting => panic!("expected Primary"),
    };

    let big_arg = "x".repeat(16 * 1024);
    let expected = IpcCommand::Activate {
        args: vec!["--tab=services".to_string(), big_arg],
    };
    let outcome = SingleInstanceGuard::acquire_or_forward_named(&mutex, &pipe, expected.clone())
        .expect("16 KiB IPC message must forward cleanly");
    assert!(matches!(
        outcome,
        SingleInstanceOutcome::ForwardedToExisting
    ));

    let received = primary
        .commands()
        .recv_timeout(Duration::from_secs(2))
        .expect("primary must reassemble multi-chunk message");
    assert_eq!(received, expected);
    drop(primary);
}

#[test]
fn drop_unblocks_promptly_even_when_client_holds_pipe_open_without_writing() {
    let pid = std::process::id();
    let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_stalled_client");
    let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_stalled_client");

    let primary = match SingleInstanceGuard::acquire_or_forward_named(
        &mutex,
        &pipe,
        IpcCommand::Activate { args: vec![] },
    )
    .expect("primary must acquire")
    {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::ForwardedToExisting => panic!("expected Primary"),
    };

    // Connect to the pipe and deliberately keep it open without writing any bytes.
    let wide_pipe = to_wide_null(&pipe);
    // SAFETY: Opens our test pipe without writing.
    let silent_client = OwnedHandle::new(unsafe {
        CreateFileW(
            wide_pipe.as_ptr(),
            FILE_GENERIC_WRITE,
            0,
            null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    })
    .expect("silent client must connect to test pipe");

    // Give the server thread a moment to enter `ReadFile` on the silent client.
    thread::sleep(Duration::from_millis(50));

    let start = Instant::now();
    drop(primary);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "SingleInstanceGuard::drop took {:?} — shutdown event failed to cancel stalled read",
        start.elapsed()
    );
    drop(silent_client);
}

#[test]
fn access_denied_on_existing_mutex_still_forwards_to_pipe() {
    let pid = std::process::id();
    let mutex = format!(r"Local\rustmgr_test_mutex_{pid}_denied_forward");
    let pipe = format!(r"\\.\pipe\rustmgr_test_pipe_{pid}_denied_forward");

    // Create an existing mutex whose DACL denies `WRITE_DAC` / `MUTANT_ALL_ACCESS` to the
    // current user, forcing a subsequent `CreateMutexW` call to fail with `ERROR_ACCESS_DENIED`.
    let user_sid = current_user_sid_string().expect("current user SID must resolve");
    let tight_sddl = format!("D:(D;;GA;;;{user_sid})(A;;GA;;;SY)");
    let wide_sddl = to_wide_null(&tight_sddl);
    let mut sd: *mut c_void = null_mut();
    // SAFETY: Valid SDDL string.
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        },
        0
    );
    let _sd_guard = OwnedLocalAlloc::new(sd).expect("SD must allocate");
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let wide_mutex = to_wide_null(&mutex);
    // SAFETY: Creates our test mutex with a restrictive DACL.
    let tight_mutex = OwnedHandle::new(unsafe { CreateMutexW(&sa, 1, wide_mutex.as_ptr()) })
        .expect("initial restrictive mutex must create");

    // Spin up a real pipe server matching that mutex.
    let pipe_handle = create_pipe_instance(&pipe).expect("test pipe must create");
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_event = Arc::new(create_manual_reset_event().expect("event"));
    let (tx, rx) = unbounded();
    let srv_shutdown = Arc::clone(&shutdown);
    let srv_event = Arc::clone(&shutdown_event);
    let srv_thread = thread::spawn(move || {
        run_pipe_server(pipe_handle, tx, srv_shutdown, srv_event);
    });

    let expected = IpcCommand::Activate {
        args: vec!["--tab=services".to_string()],
    };
    let outcome = SingleInstanceGuard::acquire_or_forward_named(&mutex, &pipe, expected.clone())
        .expect("ERROR_ACCESS_DENIED on mutex must still forward over IPC pipe");
    assert!(matches!(
        outcome,
        SingleInstanceOutcome::ForwardedToExisting
    ));
    let received = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("pipe server must receive forwarded Activate command");
    assert_eq!(received, expected);

    shutdown.store(true, Ordering::SeqCst);
    unsafe {
        SetEvent(shutdown_event.raw());
    }
    srv_thread.join().expect("server thread must finish");
    drop(tight_mutex);
}

#[test]
fn same_user_security_descriptor_builds_valid_medium_il_sddl_and_applies_to_kernel_objects() {
    let sid = current_user_sid_string().expect("current user SID must resolve on Windows");
    assert!(sid.starts_with("S-1-"), "unexpected SID format: {sid}");

    let sddl = build_same_user_sddl(&sid, true);
    assert!(sddl.contains("(A;;GA;;;SY)"));
    assert!(sddl.contains("(A;;GA;;;BA)"));
    assert!(sddl.contains(&format!("(A;;GA;;;{sid})")));
    assert!(sddl.ends_with("S:(ML;;NW;;;ME)"));
    assert!(!build_same_user_sddl(&sid, false).contains("S:(ML"));

    let attrs = SameUserSecurityAttributes::for_current_user()
        .expect("Medium-IL same-user security descriptor must compile cleanly");
    assert!(!attrs.attrs.lpSecurityDescriptor.is_null());
    assert_eq!(
        attrs.attrs.nLength as usize,
        size_of::<SECURITY_ATTRIBUTES>()
    );

    // Verify the live Windows kernel actually attaches the DACL + Medium-IL SACL to both a
    // Named Mutex and a Named Pipe.
    let pid = std::process::id();
    let mutex_name = to_wide_null(format!(r"Local\rustmgr_test_sddl_mutex_{pid}"));
    let pipe_name = format!(r"\\.\pipe\rustmgr_test_sddl_pipe_{pid}");
    // SAFETY: Creates temporary test mutex with `attrs`.
    let mutex = OwnedHandle::new(unsafe { CreateMutexW(attrs.as_ptr(), 1, mutex_name.as_ptr()) })
        .expect("mutex with Medium-IL SD must create");
    let pipe = create_pipe_instance(&pipe_name).expect("pipe with Medium-IL SD must create");

    for handle in [&mutex, &pipe] {
        let mut dacl: *mut ACL = null_mut();
        let mut sd: *mut c_void = null_mut();
        // SAFETY: Queries DACL + Mandatory Label from our own live kernel object.
        let rc = unsafe {
            GetSecurityInfo(
                handle.raw(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            )
        };
        assert_eq!(rc, 0, "GetSecurityInfo must succeed on test object");
        let _sd_guard = OwnedLocalAlloc::new(sd).expect("kernel SD must be non-null");

        // Inspect the binary DACL ACEs directly rather than substring-matching the SDDL text:
        // `ConvertSecurityDescriptorToStringSecurityDescriptorW` abbreviates built-in account
        // SIDs (such as Local Administrator `S-1-5-21-...-500` on GitHub Actions runners) to
        // two-letter SDDL aliases like `LA`, while `ConvertSidToStringSidW` on the ACE SID
        // always returns the exact canonical `S-1-...` SID string.
        let allowed_sids = dacl_allowed_sid_strings(dacl);
        assert!(
            allowed_sids.iter().any(|s| s == &sid),
            "kernel DACL should contain ACCESS_ALLOWED_ACE for current user SID {sid}, found {allowed_sids:?}"
        );
        assert!(
            allowed_sids.iter().any(|s| s == "S-1-5-18"),
            "kernel DACL should allow LocalSystem (S-1-5-18), found {allowed_sids:?}"
        );
        assert!(
            allowed_sids.iter().any(|s| s == "S-1-5-32-544"),
            "kernel DACL should allow Builtin Administrators (S-1-5-32-544), found {allowed_sids:?}"
        );

        let mut wide_out: *mut u16 = null_mut();
        // SAFETY: Converts queried SD back to SDDL string.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                &mut wide_out,
                null_mut(),
            )
        };
        assert_ne!(
            ok, 0,
            "ConvertSecurityDescriptorToStringSecurityDescriptorW"
        );
        let _str_guard =
            OwnedLocalAlloc::new(wide_out.cast::<c_void>()).expect("SDDL string allocated");
        // SAFETY: `wide_out` is a valid NUL-terminated UTF-16 string.
        let kernel_sddl = unsafe { from_wide_ptr(wide_out) };
        assert!(
            kernel_sddl.contains("ML;;NW;;;ME"),
            "kernel SACL should carry Medium Mandatory Label (NO_WRITE_UP): {kernel_sddl}"
        );
    }
}

#[test]
fn binary_dacl_sid_extraction_resolves_sddl_local_admin_alias() {
    let wide_sddl = to_wide_null("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;LA)");
    let mut sd: *mut c_void = null_mut();
    // SAFETY: Valid SDDL string using well-known aliases (`SY`, `BA`, `LA`).
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        },
        0
    );
    let _sd_guard = OwnedLocalAlloc::new(sd).expect("SD must allocate");

    let mut dacl_present = 0i32;
    let mut dacl: *mut ACL = null_mut();
    let mut dacl_defaulted = 0i32;
    // SAFETY: Queries DACL pointer from our valid self-relative SD.
    assert_ne!(
        unsafe { GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted) },
        0
    );
    assert_ne!(dacl_present, 0);

    let allowed = dacl_allowed_sid_strings(dacl);
    assert!(allowed.iter().any(|s| s == "S-1-5-18"));
    assert!(allowed.iter().any(|s| s == "S-1-5-32-544"));
    assert!(
        allowed
            .iter()
            .any(|s| s.starts_with("S-1-5-21-") && s.ends_with("-500")),
        "LA alias must expand to built-in local Administrator RID -500 SID, got {allowed:?}"
    );
}

#[test]
fn default_session_pipe_name_is_session_scoped() {
    let name = default_session_pipe_name();
    assert!(
        name.starts_with(DEFAULT_PIPE_NAME),
        "unexpected session pipe name: {name}"
    );
    if let Some(sid) = current_session_id() {
        assert_eq!(name, format!("{DEFAULT_PIPE_NAME}_s{sid}"));
    }
}
