use super::registry::*;
use super::*;
use crate::error::SysError;

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|&x| x.to_string()).collect()
}

#[test]
fn parses_quoted_unquoted_and_spaced_debugger_exe_paths() {
    assert_eq!(
        parse_debugger_exe(r#""C:\Program Files\rustmgr\rustmgr.exe" --ifeo-launched"#),
        Some(r"C:\Program Files\rustmgr\rustmgr.exe".to_string())
    );
    assert_eq!(
        parse_debugger_exe(r#""C:\Users\тест\AppData\Local\rustmgr.exe""#),
        Some(r"C:\Users\тест\AppData\Local\rustmgr.exe".to_string())
    );
    assert_eq!(
        parse_debugger_exe(r"C:\Tools\procexp64.exe /t"),
        Some(r"C:\Tools\procexp64.exe".to_string())
    );
    assert_eq!(
        parse_debugger_exe(r"C:\Program Files\Sysinternals\procexp64.exe /e"),
        Some(r"C:\Program Files\Sysinternals\procexp64.exe".to_string())
    );
    assert_eq!(
        parse_debugger_exe(r"C:\Tools\custom_debugger --flag"),
        Some(r"C:\Tools\custom_debugger".to_string())
    );
    assert_eq!(parse_debugger_exe("   "), None);
    assert_eq!(parse_debugger_exe(r#""""#), None);
    assert_eq!(parse_debugger_exe(r#""C:\unclosed\rustmgr.exe"#), None);
}

#[test]
fn formats_debugger_value_with_quotes_and_flag() {
    let formatted = format_debugger_value(Path::new(r"\\?\C:\Program Files\rustmgr\rustmgr.exe"));
    assert_eq!(
        formatted,
        r#""C:\Program Files\rustmgr\rustmgr.exe" --ifeo-launched"#
    );
}

#[test]
fn detects_and_strips_ifeo_arguments_cleanly() {
    // Non-IFEO invocations are untouched.
    let normal = s(&["--tab=performance", "--allow-multiple"]);
    assert!(!is_ifeo_invocation(&normal));
    assert_eq!(strip_ifeo_args(&normal), normal);

    // Standard Windows 10/11 Ctrl+Shift+Esc IFEO launch (`taskmgr.exe /7`).
    let ctrl_shift_esc = s(&["--ifeo-launched", r"C:\Windows\System32\Taskmgr.exe", "/7"]);
    assert!(is_ifeo_invocation(&ctrl_shift_esc));
    assert_eq!(strip_ifeo_args(&ctrl_shift_esc), Vec::<String>::new());

    // Ctrl+Alt+Del -> Task Manager (`/4`) plus explicit rustmgr tab flag.
    let with_tab = s(&[
        "--ifeo-launched",
        r"C:\Windows\System32\taskmgr.exe",
        "/4",
        "--tab=services",
    ]);
    assert_eq!(strip_ifeo_args(&with_tab), s(&["--tab=services"]));

    // Bare `taskmgr.exe` or SysWOW64 variant with `--native-taskmgr`.
    let bare = s(&["--ifeo-launched", "taskmgr.exe", "--native-taskmgr"]);
    assert_eq!(strip_ifeo_args(&bare), s(&["--native-taskmgr"]));

    let wow64 = s(&[
        "--tab=startup",
        "--ifeo-launched",
        r"C:\Windows\SysWOW64\Taskmgr.exe",
        "/d",
    ]);
    assert_eq!(strip_ifeo_args(&wow64), s(&["--tab=startup"]));

    // Quoted taskmgr path with trailing whitespace / mixed case flag.
    let quoted = s(&[
        "--IFEO-LAUNCHED",
        r#""C:\Windows\System32\Taskmgr.exe""#,
        "/2",
    ]);
    assert!(is_ifeo_invocation(&quoted));
    assert_eq!(strip_ifeo_args(&quoted), Vec::<String>::new());
}

#[test]
fn classifies_ifeo_status_accurately_across_case_and_verbatim_prefixes() {
    let self_exe = Path::new(r"C:\Program Files\rustmgr\rustmgr.exe");

    assert_eq!(classify_ifeo_status(None, self_exe), IfeoStatus::Disabled);
    assert_eq!(
        classify_ifeo_status(Some("   "), self_exe),
        IfeoStatus::Disabled
    );

    let self_dbg = r#""c:\program files\rustmgr\RUSTMGR.EXE" --ifeo-launched"#;
    let status = classify_ifeo_status(Some(self_dbg), self_exe);
    assert_eq!(
        status,
        IfeoStatus::EnabledSelf {
            debugger: self_dbg.to_string()
        }
    );
    assert!(status.is_enabled_self());
    assert!(status.is_active());
    assert_eq!(status.debugger(), Some(self_dbg));

    // Verbatim `\\?\` prefix on current_exe still matches self.
    let verbatim_self = Path::new(r"\\?\C:\Program Files\rustmgr\rustmgr.exe");
    assert!(classify_ifeo_status(Some(self_dbg), verbatim_self).is_enabled_self());

    // Different tool (Process Explorer) classifies as EnabledOther.
    let other_dbg = r#""C:\Tools\Sysinternals\procexp64.exe" /e"#;
    let other_status = classify_ifeo_status(Some(other_dbg), self_exe);
    assert_eq!(
        other_status,
        IfeoStatus::EnabledOther {
            debugger: other_dbg.to_string()
        }
    );
    assert!(!other_status.is_enabled_self());
    assert!(other_status.is_active());
    assert_eq!(other_status.debugger(), Some(other_dbg));
}

#[test]
fn enable_ifeo_validates_target_before_touching_registry() {
    let missing = Path::new(r"C:\nonexistent_rustmgr_dir_12345\rustmgr.exe");
    assert!(enable_ifeo(missing).unwrap_err().is_not_found());

    // Non-.exe existing file must be rejected as InvalidInput.
    let tmp_txt =
        std::env::temp_dir().join(format!("rustmgr_ifeo_invalid_{}.txt", std::process::id()));
    std::fs::write(&tmp_txt, b"not an exe").expect("write temp file");
    let err = enable_ifeo(&tmp_txt).expect_err("non-.exe must be rejected");
    let _ = std::fs::remove_file(&tmp_txt);
    assert!(matches!(err, SysError::InvalidInput(_)));
}

#[test]
fn live_readonly_query_ifeo_status_succeeds_without_mutation() {
    let current_exe = std::env::current_exe().expect("current_exe");
    let status = query_ifeo_status(&current_exe);
    assert!(
        !matches!(status, IfeoStatus::Error(_)),
        "read-only IFEO query should not error: {status:?}"
    );
    assert!(
        native_taskmgr_path()
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains("taskmgr.exe")
    );
}
