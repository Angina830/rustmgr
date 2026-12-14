use super::lifecycle::*;
use super::scheduling::*;
use super::shell::*;
use super::test_imports::*;
use crate::process::collector::ProcessCollector;
use crate::process::types::ProcessStatus;
use std::thread;
use std::time::Duration;

/// RAII guard ensuring test child process trees are always cleaned up even on assertion failure.
struct ChildTreeGuard(Option<std::process::Child>);

impl ChildTreeGuard {
    fn spawn() -> Self {
        let child = Command::new("cmd.exe")
            .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
            .spawn()
            .expect("test child cmd.exe must spawn");
        Self(Some(child))
    }

    fn id(&self) -> u32 {
        self.0.as_ref().unwrap().id()
    }

    fn wait(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.wait();
        }
    }
}

impl Drop for ChildTreeGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = kill_process_tree(c.id());
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[test]
fn guards_against_killing_system_pids_and_zero_affinity() {
    assert!(kill_process(0).unwrap_err().is_access_denied());
    assert!(kill_process(4).unwrap_err().is_access_denied());
    assert!(suspend_process(4).unwrap_err().is_access_denied());
    assert!(set_affinity(std::process::id(), 0).is_err());
}

#[test]
fn parses_shell_commands_and_detects_explorer() {
    assert!(is_windows_explorer("explorer.exe"));
    assert!(is_windows_explorer("EXPLORER.EXE"));
    assert!(!is_windows_explorer("notepad.exe"));

    assert_eq!(
        parse_shell_command_exe(
            r#""C:\Users\zakur\AppData\Local\rustyfiles\current\rustyfiles.exe" "%1""#
        ),
        Some(PathBuf::from(
            r"C:\Users\zakur\AppData\Local\rustyfiles\current\rustyfiles.exe"
        ))
    );
    assert_eq!(
        parse_shell_command_exe(r"C:\Windows\Explorer.exe %1"),
        Some(PathBuf::from(r"C:\Windows\Explorer.exe"))
    );
    assert_eq!(parse_shell_command_exe("   "), None);

    assert_eq!(
        split_command_line(r#""C:\Program Files\App\tool.exe" --flag 1"#),
        Some((
            r"C:\Program Files\App\tool.exe".to_string(),
            "--flag 1".to_string()
        ))
    );
    assert_eq!(
        split_command_line("cmd /k dir"),
        Some(("cmd".to_string(), "/k dir".to_string()))
    );
    assert_eq!(
        split_command_line("notepad"),
        Some(("notepad".to_string(), String::new()))
    );
    assert_eq!(split_command_line("  "), None);

    let expanded = expand_env_vars(r"%SystemRoot%\explorer.exe");
    assert!(
        !expanded.contains("%SystemRoot%")
            && expanded.to_ascii_lowercase().ends_with("explorer.exe"),
        "expected SystemRoot expansion, got '{expanded}'"
    );
    assert_eq!(
        expand_env_vars(r"%NONEXISTENT_RUSTMGR_VAR%\bin"),
        r"%NONEXISTENT_RUSTMGR_VAR%\bin"
    );
}

#[test]
fn lifecycle_priority_affinity_ecoqos_suspend_resume_and_kill_tree_on_test_child() {
    let mut child = ChildTreeGuard::spawn();
    let pid = child.id();
    // Wait briefly for `cmd.exe` to spawn its `ping.exe` child.
    thread::sleep(Duration::from_millis(250));

    // Priority roundtrip.
    set_priority(pid, ProcessPriority::BelowNormal).expect("set BelowNormal");
    assert_eq!(
        get_priority(pid).expect("get priority"),
        ProcessPriority::BelowNormal
    );
    set_priority(pid, ProcessPriority::Normal).expect("restore Normal");

    // Affinity roundtrip (pin to CPU 0, then restore system mask).
    let orig_aff = get_affinity(pid).expect("get affinity");
    assert_ne!(orig_aff.system_mask, 0);
    set_affinity(pid, 1).expect("pin to core 0");
    assert_eq!(
        get_affinity(pid).expect("get pinned affinity").process_mask,
        1
    );
    set_affinity(pid, orig_aff.system_mask).expect("restore full affinity");

    // Efficiency Mode (EcoQoS) toggle: Windows updates ProcessPowerThrottling asynchronously
    // (~1-15ms), so poll briefly for kernel propagation before asserting.
    let wait_eco_state = |expected: bool| -> bool {
        for _ in 0..40 {
            if get_efficiency_mode(pid) == expected {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        false
    };
    set_efficiency_mode(pid, true).expect("enable EcoQoS");
    assert!(wait_eco_state(true), "EcoQoS should report active");
    set_efficiency_mode(pid, false).expect("disable EcoQoS");
    assert!(wait_eco_state(false), "EcoQoS should report inactive");

    // Suspend -> verify collector detects Suspended -> Resume -> verify Running.
    suspend_process(pid).expect("suspend child");
    thread::sleep(Duration::from_millis(50));
    let mut collector = ProcessCollector::new();
    let procs = collector.collect().expect("collect while suspended");
    let entry = procs
        .iter()
        .find(|p| p.pid == pid)
        .expect("child must exist");
    assert_eq!(entry.status, ProcessStatus::Suspended);

    resume_process(pid).expect("resume child");
    thread::sleep(Duration::from_millis(50));
    let procs = collector.collect().expect("collect after resume");
    let entry = procs
        .iter()
        .find(|p| p.pid == pid)
        .expect("child must exist");
    assert_eq!(entry.status, ProcessStatus::Running);

    // Kill process tree cleans up both `cmd.exe` and its `ping.exe` descendant.
    let report = kill_process_tree(pid).expect("kill_process_tree must succeed");
    assert!(report.terminated.contains(&pid));
    child.wait();
}

#[test]
fn sha256_matches_nist_vectors_and_url_builders_reject_unsafe_schemes() {
    let dir = std::env::temp_dir().join(format!("rustmgr-sha-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let empty_file = dir.join("empty.bin");
    let abc_file = dir.join("abc.txt");
    std::fs::write(&empty_file, b"").expect("write empty");
    std::fs::write(&abc_file, b"abc").expect("write abc");

    assert_eq!(
        compute_file_sha256(&empty_file).expect("sha256 empty"),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        compute_file_sha256(&abc_file).expect("sha256 abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let _ = std::fs::remove_dir_all(&dir);

    let google = google_process_search_url("svchost.exe & calc");
    assert!(google.starts_with("https://www.google.com/search?q="));
    assert!(google.contains("svchost.exe%20%26%20calc"));

    let vt = virustotal_file_url("ABCDEF012345");
    assert_eq!(vt, "https://www.virustotal.com/gui/file/abcdef012345");

    assert!(open_url_in_browser("http://example.com").is_err());
    assert!(open_url_in_browser("file:///C:/Windows/win.ini").is_err());
    assert!(open_url_in_browser("javascript:alert(1)").is_err());
    assert!(open_url_in_browser("https://").is_err());
}

#[test]
fn restart_process_relaunches_harmless_child_and_cleans_up() {
    let child = ChildTreeGuard::spawn();
    let pid = child.id();
    thread::sleep(Duration::from_millis(120));

    let new_pid = restart_process(pid, None)
        .expect("restart_process must succeed on owned child")
        .expect("CreateProcessW must return new PID");
    assert_ne!(new_pid, pid);

    thread::sleep(Duration::from_millis(100));
    let _ = kill_process_tree(new_pid);
    drop(child);
}
