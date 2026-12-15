use super::enumerate::*;
use super::file_locks::*;
use super::object_name::*;
use super::test_imports::*;
use super::*;
use std::fs::OpenOptions;
use std::io::Write as _;
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_NORMAL, GetShortPathNameW, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT,
};

#[test]
fn only_duplicate_handles_that_need_more_information() {
    assert!(needs_duplicate(None));
    for kind in [
        "Process",
        "Thread",
        "File",
        "Key",
        "Event",
        "Mutant",
        "Section",
        "ALPC Port",
    ] {
        assert!(needs_duplicate(Some(kind)), "{kind}");
    }
    for kind in [
        "EtwRegistration",
        "IoCompletion",
        "WaitCompletionPacket",
        "TpWorkerFactory",
    ] {
        assert!(!needs_duplicate(Some(kind)), "{kind}");
    }
}

#[test]
fn cancelled_handle_scans_do_not_publish_partial_results() {
    use std::cell::Cell;
    let pid = std::process::id();
    assert!(
        enumerate_process_handles_cancellable(pid, || true)
            .unwrap()
            .is_none()
    );
    let checks = Cell::new(0);
    let result = enumerate_process_handles_cancellable(pid, || {
        checks.set(checks.get() + 1);
        checks.get() >= 4
    });
    assert!(result.unwrap().is_none());
}

#[test]
fn enumerates_own_process_handles_including_open_temp_file() {
    let tmp = std::env::temp_dir().join(format!(
        "rustmgr_handle_enum_test_{}.tmp",
        std::process::id()
    ));
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&tmp)
        .expect("create temp test file");
    let _ = writeln!(f, "rustmgr handle test");

    let result = enumerate_process_handles(std::process::id()).expect("enumerate own handles");
    assert!(result.total_handles > 0);
    assert!(!result.access_denied);
    assert!(!result.handles.is_empty());

    let expected_name = tmp
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_ascii_lowercase();
    let found = result.handles.iter().any(|h| {
        h.object_type == "File"
            && h.name
                .as_deref()
                .is_some_and(|n| n.to_ascii_lowercase().contains(&expected_name))
    });
    assert!(
        found,
        "expected to find open temp file '{expected_name}' in own handles"
    );

    drop(f);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn who_locks_file_detects_current_process_holding_open_file() {
    let tmp = std::env::temp_dir().join(format!(
        "rustmgr_lock_finder_test_{}.txt",
        std::process::id()
    ));
    let mut f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .open(&tmp)
        .expect("open lock test file");
    let _ = writeln!(f, "locked content");

    let lockers = find_file_lockers(&tmp).expect("find_file_lockers must succeed");
    let my_pid = std::process::id();
    let self_locker = lockers.iter().find(|l| l.pid == my_pid).unwrap_or_else(|| {
        panic!(
            "expected current PID {my_pid} in lockers for {}, got {lockers:?}",
            tmp.display()
        )
    });
    assert!(
        !self_locker.matched_handles.is_empty(),
        "NT handle scan must find matching open file handle across live desktop, got {self_locker:?}"
    );

    drop(f);
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn who_locks_file_detects_cyrillic_quoted_file_and_case_insensitive_directory() {
    let dir = std::env::temp_dir().join(format!("rustmgr_Папка_Тест_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create Cyrillic temp dir");
    let file_path = dir.join("Документ_Тест.txt");
    let mut f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .open(&file_path)
        .expect("open Cyrillic file");
    let _ = writeln!(f, "кириллица");

    let my_pid = std::process::id();
    let quoted = PathBuf::from(format!("\"{}\"", file_path.display()));
    let file_lockers = find_file_lockers(&quoted).expect("quoted Cyrillic file lock scan");
    let dir_lockers = find_file_lockers(&dir).expect("Cyrillic directory lock scan");
    let upper_dir = std::env::temp_dir().join(format!("rustmgr_ПАПКА_ТЕСТ_{}", std::process::id()));
    let upper_dir_lockers =
        find_file_lockers(&upper_dir).expect("mixed-case Cyrillic directory lock scan");

    drop(f);
    let _ = std::fs::remove_file(&file_path);
    let _ = std::fs::remove_dir(&dir);

    assert!(
        file_lockers
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "must detect quoted Cyrillic file lock via handle scan, got {file_lockers:?}"
    );
    assert!(
        dir_lockers
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "must detect Cyrillic directory lock via open child file, got {dir_lockers:?}"
    );
    assert!(
        upper_dir_lockers
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "must match Cyrillic directory case-insensitively on NTFS, got {upper_dir_lockers:?}"
    );
}

#[test]
fn resolves_kernel_object_type_names_without_fallback_for_protected_processes() {
    ensure_type_index_cache_populated();
    let cache = type_index_cache().read();
    assert!(
        cache.values().any(|v| v == "File") && cache.values().any(|v| v == "Key"),
        "ObjectTypesInformation must populate File and Key kernel type names"
    );
    drop(cache);

    let sys_scan = enumerate_process_handles(4).expect("PID 4 handle scan");
    assert!(
        !sys_scan
            .handles
            .iter()
            .any(|h| h.object_type.starts_with("Type #")),
        "protected kernel handles must resolve real type names instead of 'Type #N'"
    );
}

#[test]
fn handle_enumeration_never_hangs_on_blocking_synchronous_named_pipe() {
    let pipe_name = format!(
        r"\\.\pipe\rustmgr_sync_pipe_hang_test_{}",
        std::process::id()
    );
    let wide_pipe = to_wide_null(&pipe_name);

    // Create a synchronous (non-overlapped!) named pipe server.
    let server_raw = unsafe {
        CreateNamedPipeW(
            wide_pipe.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_WAIT,
            2,
            512,
            512,
            0,
            null(),
        )
    };
    let server = OwnedHandle::new(server_raw).expect("CreateNamedPipeW");

    // Connect a synchronous client and start a blocking ReadFile on the server so the
    // pipe's synchronous file lock is held in kernel mode (classic NtQueryObject hang trigger!).
    let client_name = wide_pipe.clone();
    let client_handle = OwnedHandle::new(unsafe {
        CreateFileW(
            client_name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    })
    .expect("connect pipe client");

    let server_raw_num = server.raw() as usize;
    let reader_thread = thread::spawn(move || {
        let h = server_raw_num as HANDLE;
        let _ = unsafe { ConnectNamedPipe(h, null_mut()) };
        let mut buf = [0u8; 16];
        let mut read = 0u32;
        // Blocks synchronously until client writes a byte!
        unsafe {
            ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut read, null_mut());
        }
    });
    thread::sleep(Duration::from_millis(50));

    // Enumerate own handles while the synchronous pipe ReadFile is blocked!
    let start = Instant::now();
    let scan = enumerate_process_handles(std::process::id())
        .expect("handle scan must not hang on synchronous pipe");
    let elapsed = start.elapsed();

    // Unblock the reader thread cleanly by writing 1 byte from the client.
    let byte = [42u8; 1];
    let mut written = 0u32;
    unsafe {
        WriteFile(
            client_handle.raw(),
            byte.as_ptr(),
            1,
            &mut written,
            null_mut(),
        );
    }
    let _ = reader_thread.join();
    drop(client_handle);
    drop(server);

    assert!(
        elapsed < Duration::from_secs(3),
        "handle scan took too long ({elapsed:?}); suspected hang!"
    );
    assert!(scan.total_handles > 0);
}

#[test]
fn decode_unicode_string_in_buf_rejects_out_of_bounds_pointers() {
    let mut buf = [0u8; 16];
    let ok_wide: [u16; 4] = [b'F' as u16, b'i' as u16, b'l' as u16, b'e' as u16];
    for (i, ch) in ok_wide.iter().enumerate() {
        buf[i * 2..i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
    }
    let valid = UnicodeString {
        length: 8,
        maximum_length: 8,
        buffer: buf.as_mut_ptr().cast::<u16>(),
    };
    assert_eq!(decode_unicode_string_in_buf(&valid, &buf), "File");

    // Length extends past buffer end -> safely rejected.
    let too_long = UnicodeString {
        length: 32,
        maximum_length: 32,
        buffer: buf.as_mut_ptr().cast::<u16>(),
    };
    assert_eq!(decode_unicode_string_in_buf(&too_long, &buf), "");

    // Pointer before buffer start -> safely rejected.
    let low_ptr = UnicodeString {
        length: 4,
        maximum_length: 4,
        buffer: 0x10usize as *mut u16,
    };
    assert_eq!(decode_unicode_string_in_buf(&low_ptr, &buf), "");
}

#[test]
fn enumerate_process_handles_prioritizes_files_past_display_cap() {
    use windows_sys::Win32::System::Threading::CreateEventW;

    // Allocate > MAX_DISPLAY_HANDLES (1,500) Event handles BEFORE opening the temp file so
    // the file receives a high handle value past the 1,500th slot in the process handle table.
    let mut events = Vec::with_capacity(MAX_DISPLAY_HANDLES + 64);
    for _ in 0..(MAX_DISPLAY_HANDLES + 64) {
        let raw = unsafe { CreateEventW(null(), 0, 0, null()) };
        if let Some(h) = OwnedHandle::new(raw) {
            events.push(h);
        }
    }
    assert!(events.len() > MAX_DISPLAY_HANDLES);

    let tmp = std::env::temp_dir().join(format!(
        "rustmgr_high_handle_slot_test_{}.tmp",
        std::process::id()
    ));
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .open(&tmp)
        .expect("open temp file at high handle slot");

    let scan = enumerate_process_handles(std::process::id()).expect("enumerate own handles");
    drop(f);
    drop(events);
    let _ = std::fs::remove_file(&tmp);

    assert!(scan.total_handles > MAX_DISPLAY_HANDLES);
    assert!(scan.truncated);
    let expected = tmp
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_ascii_lowercase();
    assert!(
        scan.handles.iter().any(|h| {
            h.object_type == "File"
                && h.name
                    .as_deref()
                    .is_some_and(|n| n.to_ascii_lowercase().contains(&expected))
        }),
        "File handle opened past MAX_DISPLAY_HANDLES slot must still be prioritized and returned"
    );
}

#[test]
fn who_locks_file_detects_exclusive_lock_and_named_pipe() {
    use std::os::windows::fs::OpenOptionsExt as _;

    // 1. Exclusive lock (`FILE_SHARE_NONE` = share_mode(0))
    let excl_path = std::env::temp_dir().join(format!(
        "rustmgr_exclusive_lock_test_{}.bin",
        std::process::id()
    ));
    let excl_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .share_mode(0)
        .open(&excl_path)
        .expect("open file exclusively with FILE_SHARE_NONE");

    let my_pid = std::process::id();
    let excl_lockers = find_file_lockers(&excl_path).expect("scan exclusively locked file");
    drop(excl_file);
    let _ = std::fs::remove_file(&excl_path);

    assert!(
        excl_lockers
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "must detect exclusively locked file (FILE_SHARE_NONE), got {excl_lockers:?}"
    );

    // 2. Named pipe path normalization (`\\.\pipe\...` <-> `\Device\NamedPipe\...`)
    //    and per-process handle enumeration showing clean Win32 pipe names without hanging.
    let pipe_suffix = format!("rustmgr_pipe_lock_finder_test_{}", std::process::id());
    let dos_pipe = format!(r"\\.\pipe\{pipe_suffix}");
    let nt_pipe = format!(r"\Device\NamedPipe\{pipe_suffix}");
    assert_eq!(
        normalize_path_for_match(&dos_pipe),
        normalize_path_for_match(&nt_pipe)
    );
    assert_eq!(
        normalize_path_for_match(r"\??\UNC\FileServer\Share\Кириллица.txt"),
        r"\\fileserver\share\кириллица.txt"
    );

    let wide_pipe = to_wide_null(&dos_pipe);
    let server_raw = unsafe {
        CreateNamedPipeW(
            wide_pipe.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_WAIT,
            1,
            256,
            256,
            0,
            null(),
        )
    };
    let server = OwnedHandle::new(server_raw).expect("CreateNamedPipeW");
    let own_handles =
        enumerate_process_handles(my_pid).expect("enumerate own handles with live pipe");
    let pipe_scan_start = Instant::now();
    let _ = find_file_lockers(Path::new(&dos_pipe)).expect("named-pipe lock scan must not err");
    let pipe_elapsed = pipe_scan_start.elapsed();
    drop(server);

    assert!(
        pipe_elapsed < Duration::from_secs(6),
        "named-pipe lock scan exceeded budget ({pipe_elapsed:?})"
    );
    assert!(
        own_handles.handles.iter().any(|h| {
            h.object_type == "File"
                && h.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&dos_pipe))
        }),
        "own process handles must expose live named pipe translated to '{dos_pipe}'"
    );
}

fn get_short_path_name_for_test(path: &Path) -> Option<PathBuf> {
    let wide = to_wide_null(path);
    let mut buf = vec![0u16; wide.len().max(260)];
    // SAFETY: `wide` is NUL-terminated UTF-16; `buf` is writable.
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return None;
    }
    if (len as usize) >= buf.len() {
        buf.resize(len as usize + 1, 0);
        let len2 = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if len2 == 0 || (len2 as usize) >= buf.len() {
            return None;
        }
        return Some(PathBuf::from(String::from_utf16_lossy(
            &buf[..len2 as usize],
        )));
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &buf[..len as usize],
    )))
}

#[test]
fn who_locks_file_normalizes_83_short_and_long_paths() {
    assert_eq!(
        split_at_last_tilde_component(r"C:\Users\RUNNER~1\AppData\Local\Temp\doc.txt"),
        Some((r"C:\Users\RUNNER~1", r"\AppData\Local\Temp\doc.txt"))
    );
    assert_eq!(
        split_at_last_tilde_component(r"C:\Users\RUNNER~1\RUSTMG~1\LONG_F~1.TXT"),
        Some((r"C:\Users\RUNNER~1\RUSTMG~1\LONG_F~1.TXT", ""))
    );
    assert_eq!(
        split_at_last_tilde_component(r"C:\Users\runneradmin\AppData\Local\Temp\doc.txt"),
        None
    );
    assert!(same_drive_if_dos(
        r"c:\users\runner~1\doc.txt",
        r"c:\users\runneradmin\doc.txt"
    ));
    assert!(!same_drive_if_dos(
        r"d:\progra~1\doc.txt",
        r"c:\users\runneradmin\doc.txt"
    ));
    assert_eq!(
        normalize_path_for_match(r"\\?\pipe\rustmgr_test"),
        r"\\.\pipe\rustmgr_test"
    );

    let long_dir_raw = std::env::temp_dir().join(format!(
        "rustmgr_long_83_normalization_dir_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&long_dir_raw).expect("create long test dir");
    let long_dir = canonicalize_query_path(&long_dir_raw);
    let long_file = long_dir.join("long_lock_target_filename_83_test.txt");
    {
        let mut init = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&long_file)
            .expect("create long test file");
        let _ = writeln!(init, "8.3 short/long path lock test");
    }

    let short_dir = get_short_path_name_for_test(&long_dir).expect("GetShortPathNameW(dir)");
    let short_file = get_short_path_name_for_test(&long_file).expect("GetShortPathNameW(file)");

    // Verify cached expansion resolves both existing 8.3 paths and nonexistent `~$` children
    // under an existing 8.3 parent directory.
    let mut cache = FxHashMap::default();
    if short_file.to_string_lossy().contains('~') {
        let expanded = expand_long_path_cached(&short_file.to_string_lossy(), &mut cache)
            .expect("existing 8.3 file path must expand to long path");
        assert_eq!(
            normalize_path_for_match(&expanded),
            normalize_path_for_match(&long_file.to_string_lossy())
        );
    }
    if short_dir.to_string_lossy().contains('~') {
        let missing_child = format!(r"{}\~$unlinked_temp.docx", short_dir.display());
        let expanded_missing = expand_long_path_cached(&missing_child, &mut cache)
            .expect("unlinked child under 8.3 parent must still expand parent prefix");
        assert_eq!(
            normalize_path_for_match(&expanded_missing),
            normalize_path_for_match(&format!(r"{}\~$unlinked_temp.docx", long_dir.display()))
        );
    }

    let my_pid = std::process::id();

    // Case A: Process holds open handle via 8.3 SHORT path (mirrors GitHub Actions `RUNNER~1`);
    // queries with both LONG and SHORT file & directory paths must match our handle.
    let short_handle = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&short_file)
        .expect("open test file via 8.3 short path");
    let lockers_by_long = find_file_lockers(&long_file).expect("query by long file path");
    let lockers_by_short = find_file_lockers(&short_file).expect("query by short file path");
    let dir_lockers_by_long = find_file_lockers(&long_dir).expect("query by long dir path");
    let dir_lockers_by_short = find_file_lockers(&short_dir).expect("query by short dir path");
    drop(short_handle);

    let long_match = lockers_by_long
        .iter()
        .find(|l| l.pid == my_pid && !l.matched_handles.is_empty())
        .unwrap_or_else(|| {
            panic!(
                "file opened via 8.3 short path '{}' must match long query '{}', got {lockers_by_long:?}",
                short_file.display(),
                long_file.display()
            )
        });
    assert!(
        long_match.matched_handles.iter().any(|(_, p)| {
            normalize_path_for_match(p) == normalize_path_for_match(&long_file.to_string_lossy())
        }),
        "matched handle path should report expanded long path '{}', got {:?}",
        long_file.display(),
        long_match.matched_handles
    );
    assert!(
        lockers_by_short
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "file opened via 8.3 short path '{}' must match short query, got {lockers_by_short:?}",
        short_file.display()
    );
    assert!(
        dir_lockers_by_long
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "file opened via 8.3 short path must match long directory query, got {dir_lockers_by_long:?}"
    );
    assert!(
        dir_lockers_by_short
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "file opened via 8.3 short path must match short directory query, got {dir_lockers_by_short:?}"
    );

    // Case B: Process holds open handle via LONG path; queries with 8.3 SHORT file & dir paths
    // must also match our handle.
    let long_handle = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&long_file)
        .expect("open test file via long path");
    let rev_file_lockers =
        find_file_lockers(&short_file).expect("query long-held file by short path");
    let rev_dir_lockers = find_file_lockers(&short_dir).expect("query long-held dir by short path");
    drop(long_handle);

    let _ = std::fs::remove_file(&long_file);
    let _ = std::fs::remove_dir(&long_dir);

    assert!(
        rev_file_lockers
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "file opened via long path must match 8.3 short file query, got {rev_file_lockers:?}"
    );
    assert!(
        rev_dir_lockers
            .iter()
            .any(|l| l.pid == my_pid && !l.matched_handles.is_empty()),
        "file opened via long path must match 8.3 short dir query, got {rev_dir_lockers:?}"
    );
}

#[test]
fn single_pass_filtered_handle_query_skips_unrelated_entries() {
    let header = SystemHandleInformationExHeader {
        number_of_handles: 3,
        reserved: 0,
    };
    let make_entry =
        |pid: usize, handle_value: usize, type_idx: u16| SystemHandleTableEntryInfoEx {
            object: 0x1000 + handle_value,
            unique_process_id: pid,
            handle_value,
            granted_access: 0x0012_019F,
            creator_back_trace_index: 0,
            object_type_index: type_idx,
            handle_attributes: 0,
            reserved: 0,
        };
    let raw_entries = [
        make_entry(100, 0x10, 37),
        make_entry(200, 0x20, 37),
        make_entry(100, 0x30, 44),
    ];

    let total_bytes = size_of::<SystemHandleInformationExHeader>()
        + raw_entries.len() * size_of::<SystemHandleTableEntryInfoEx>();
    let mut buf = vec![0u8; total_bytes];
    unsafe {
        std::ptr::write_unaligned(
            buf.as_mut_ptr().cast::<SystemHandleInformationExHeader>(),
            header,
        );
        let base = buf
            .as_mut_ptr()
            .add(size_of::<SystemHandleInformationExHeader>());
        for (i, entry) in raw_entries.iter().enumerate() {
            std::ptr::write_unaligned(
                base.add(i * size_of::<SystemHandleTableEntryInfoEx>())
                    .cast::<SystemHandleTableEntryInfoEx>(),
                *entry,
            );
        }
    }

    let (total, pid100) =
        parse_filtered_handle_entries(&buf, buf.len(), |e| e.unique_process_id == 100);
    assert_eq!(total, 3);
    assert_eq!(pid100.len(), 2);
    assert_eq!(pid100[0].handle_value, 0x10);
    assert_eq!(pid100[1].handle_value, 0x30);

    let (total_files, type37) =
        parse_filtered_handle_entries(&buf, buf.len(), |e| e.object_type_index == 37);
    assert_eq!(total_files, 3);
    assert_eq!(type37.len(), 2);
    assert_eq!(type37[0].unique_process_id, 100);
    assert_eq!(type37[1].unique_process_id, 200);

    // Live sanity check: total system handles far exceed our own process's subset.
    let my_pid = std::process::id() as usize;
    let (live_total, live_own) = query_system_handles_filtered(|e| e.unique_process_id == my_pid)
        .expect("live filtered system handle query must succeed");
    assert!(live_total > live_own.len());
    assert!(!live_own.is_empty());
    assert!(live_own.iter().all(|e| e.unique_process_id == my_pid));
}

#[test]
fn count_process_handles_by_type_returns_nonzero_counts_for_current_process() {
    let counts = count_process_handles_by_type(std::process::id())
        .expect("count_process_handles_by_type must succeed for current process");
    assert!(!counts.is_empty(), "expected non-empty handle type counts");
    let total: usize = counts.iter().map(|(_, count)| *count).sum();
    assert!(total > 0, "expected summed handle counts > 0");
    for pair in counts.windows(2) {
        assert!(
            pair[0].1 > pair[1].1 || (pair[0].1 == pair[1].1 && pair[0].0 <= pair[1].0),
            "expected descending count / ascending name sort, got {:?}",
            counts
        );
    }
}
