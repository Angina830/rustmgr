//! Security enforcement for `rustmgr-svc`:
//! - Hardened Named Pipe SDDL DACL + Medium-IL mandatory label (`PipeSecurityAttributes`)
//! - Per-connection caller verification (PID, non-AppContainer, >= Medium IL, canonical sibling `rustmgr.exe`)
//! - Critical Windows system process & self-protection guard

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use sys_core::error::{Result, SysError};
use sys_core::process::ProcessCollector;
use sys_core::win32::handle::{OwnedHandle, OwnedLocalAlloc};
use sys_core::win32::strings::{from_wide_null, to_wide_null};
use tracing::warn;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, SECURITY_ATTRIBUTES,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel, TokenIsAppContainer,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::SystemServices::SECURITY_MANDATORY_MEDIUM_RID;
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

/// Exact executable filename permitted to connect to the helper service pipe.
pub const EXPECTED_CLIENT_EXE_NAME: &str = "rustmgr.exe";

/// Hardened SDDL for `\\.\pipe\rustmgr_svc_v1`:
/// - `D:(A;;GA;;;SY)` — `LOCAL SYSTEM`: Full control
/// - `(A;;GA;;;BA)` — `Built-in Administrators`: Full control
/// - `(A;;GRGW;;;IU)` — `Interactive Users`: Read/Write (NEVER Everyone/Anonymous/Network)
/// - `S:(ML;;NW;;;ME)` — Medium Integrity Level mandatory label (`NO_WRITE_UP`) so interactive
///   Medium-IL `rustmgr.exe` can connect while Low/Untrusted/AppContainer processes are denied.
pub const SERVICE_PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)S:(ML;;NW;;;ME)";

/// Critical Windows processes (plus our own service binary) that the helper service refuses
/// to terminate, suspend, resume, reprioritize, or throttle.
const PROTECTED_IMAGE_NAMES: &[&str] = &[
    "system",
    "system idle process",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "winlogon.exe",
    "rustmgr-svc.exe",
];

/// RAII wrapper holding a Windows `SECURITY_ATTRIBUTES` backed by a `LocalAlloc`-managed
/// security descriptor created from SDDL.
pub struct PipeSecurityAttributes {
    _sd: OwnedLocalAlloc,
    attrs: SECURITY_ATTRIBUTES,
}

impl PipeSecurityAttributes {
    /// Builds the hardened production security descriptor for the helper service pipe.
    ///
    /// Fails closed if SDDL conversion fails (never falls back to a null/default DACL).
    pub fn service_default() -> Result<Self> {
        Self::from_sddl(SERVICE_PIPE_SDDL)
    }

    /// Parses an SDDL string into a non-inheritable [`SECURITY_ATTRIBUTES`] struct.
    pub fn from_sddl(sddl: &str) -> Result<Self> {
        let wide_sddl = to_wide_null(sddl);
        let mut sd: *mut c_void = null_mut();
        // SAFETY: `wide_sddl` is a valid NUL-terminated UTF-16 string; `sd` receives a
        // `LocalAlloc`-allocated security descriptor freed by `OwnedLocalAlloc` on drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(SysError::last_win32(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW",
            ));
        }
        let sd_guard = OwnedLocalAlloc::new(sd).ok_or_else(|| {
            SysError::last_win32(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW returned null",
            )
        })?;
        Ok(Self {
            attrs: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
            _sd: sd_guard,
        })
    }

    /// Returns a pointer valid for the lifetime of `self`.
    #[must_use]
    pub fn as_ptr(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attrs
    }
}

/// Verified metadata for a connected Named Pipe client that passed all security checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedClient {
    /// Win32 process identifier of the connected client.
    pub pid: u32,
    /// Canonical executable image path of the connected client.
    pub image_path: PathBuf,
    /// Mandatory Integrity Level RID (guaranteed `>= SECURITY_MANDATORY_MEDIUM_RID`).
    pub integrity_rid: u32,
}

/// Caller authorization policy enforced on every Named Pipe connection.
///
/// In production builds, this policy strictly authorizes ONLY the canonical sibling
/// `rustmgr.exe` binary located in the same directory as `rustmgr-svc.exe`.
#[derive(Debug, Clone)]
pub struct ClientPolicy {
    expected_client_exe: PathBuf,
    #[cfg(test)]
    enforce_rustmgr_filename: bool,
}

impl ClientPolicy {
    /// Creates the strict production policy for the currently executing `rustmgr-svc.exe`.
    pub fn for_current_service_exe() -> Result<Self> {
        let current = std::env::current_exe()?;
        Self::sibling_rustmgr(&current)
    }

    /// Creates the strict production policy authorizing only the sibling `rustmgr.exe`
    /// in the same directory as `service_exe`.
    pub fn sibling_rustmgr(service_exe: &Path) -> Result<Self> {
        let expected_client_exe = resolve_sibling_client_exe(service_exe)?;
        Ok(Self {
            expected_client_exe,
            #[cfg(test)]
            enforce_rustmgr_filename: true,
        })
    }

    /// Test-only constructor allowing integration tests to connect from the test runner binary.
    #[cfg(test)]
    pub(crate) fn for_test_exe(exe: PathBuf) -> Self {
        Self {
            expected_client_exe: exe,
            enforce_rustmgr_filename: false,
        }
    }

    /// Returns the uncanonicalized expected sibling client path.
    #[must_use]
    pub fn expected_client_exe(&self) -> &Path {
        &self.expected_client_exe
    }

    /// Resolves and canonicalizes the expected sibling `rustmgr.exe` on disk.
    ///
    /// Fails closed if the sibling binary is missing or not a regular file.
    pub fn canonical_expected_client_exe(&self) -> Result<PathBuf> {
        let canonical =
            std::fs::canonicalize(&self.expected_client_exe).map_err(|e| SysError::NotFound {
                context: format!(
                    "expected sibling client '{}': {e}",
                    self.expected_client_exe.display()
                ),
            })?;
        if !canonical.is_file() {
            return Err(SysError::AccessDenied {
                context: format!(
                    "expected sibling client '{}' is not a regular file",
                    canonical.display()
                ),
            });
        }
        Ok(canonical)
    }

    /// Performs mandatory caller verification on an accepted Named Pipe connection:
    /// 1. Resolves client PID via `GetNamedPipeClientProcessId`.
    /// 2. Opens a single `PROCESS_QUERY_LIMITED_INFORMATION` handle to prevent PID-reuse races.
    /// 3. Verifies client token has `TokenIsAppContainer == 0` and `TokenIntegrityLevel >= Medium`.
    /// 4. Queries `QueryFullProcessImageNameW`, canonicalizes both client and expected sibling
    ///    `rustmgr.exe` paths, and enforces strict case-insensitive equality.
    pub fn verify_connected_client(&self, pipe: &OwnedHandle) -> Result<VerifiedClient> {
        let client_pid = query_pipe_client_pid(pipe)?;
        if client_pid == 0 {
            return Err(SysError::AccessDenied {
                context: "pipe client reported invalid PID 0".to_string(),
            });
        }

        // Hold one process handle for BOTH token and image-path verification to prevent TOCTOU.
        // SAFETY: Read-only limited process query handle closed by `OwnedHandle`.
        let raw_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, client_pid) };
        let proc_handle = OwnedHandle::new(raw_proc).ok_or_else(|| {
            SysError::last_win32(format!(
                "OpenProcess(QUERY_LIMITED, client_pid={client_pid})"
            ))
        })?;

        let integrity_rid = verify_process_token_integrity(&proc_handle, client_pid)?;
        let raw_client_path = query_process_image_path_from_handle(&proc_handle, client_pid)?;

        let canonical_client = std::fs::canonicalize(&raw_client_path).map_err(|e| {
            warn!(
                pid = client_pid,
                path = %raw_client_path.display(),
                error = %e,
                "rejecting pipe client whose image path failed canonicalization"
            );
            SysError::AccessDenied {
                context: format!(
                    "cannot canonicalize pipe client executable (pid={client_pid}): {e}"
                ),
            }
        })?;
        if !canonical_client.is_file() {
            return Err(SysError::AccessDenied {
                context: format!(
                    "pipe client path '{}' is not a regular file",
                    canonical_client.display()
                ),
            });
        }

        let canonical_expected = self.canonical_expected_client_exe().map_err(|err| {
            warn!(
                pid = client_pid,
                expected = %self.expected_client_exe.display(),
                error = %err,
                "rejecting pipe client because sibling rustmgr.exe is missing"
            );
            SysError::AccessDenied {
                context: format!("sibling client executable unavailable: {err}"),
            }
        })?;

        #[cfg(test)]
        let require_rustmgr_name = self.enforce_rustmgr_filename;
        #[cfg(not(test))]
        let require_rustmgr_name = true;

        if !paths_match_strict(&canonical_client, &canonical_expected, require_rustmgr_name) {
            warn!(
                pid = client_pid,
                client = %canonical_client.display(),
                expected = %canonical_expected.display(),
                "rejected unauthorized pipe client executable"
            );
            return Err(SysError::AccessDenied {
                context: format!(
                    "unauthorized pipe client executable (pid={client_pid}): expected sibling {EXPECTED_CLIENT_EXE_NAME}"
                ),
            });
        }

        Ok(VerifiedClient {
            pid: client_pid,
            image_path: canonical_client,
            integrity_rid,
        })
    }
}

/// Computes the expected sibling `rustmgr.exe` path in the same directory as `service_exe`.
pub fn resolve_sibling_client_exe(service_exe: &Path) -> Result<PathBuf> {
    let raw = service_exe.to_str().ok_or_else(|| {
        SysError::InvalidInput("service executable path is not valid UTF-8".to_string())
    })?;
    if normalize_windows_path_for_match(raw).is_none() {
        return Err(SysError::InvalidInput(format!(
            "service executable path '{}' is not a canonical absolute Windows path",
            service_exe.display()
        )));
    }
    let parent = service_exe.parent().ok_or_else(|| {
        SysError::InvalidInput(format!(
            "service executable '{}' has no parent directory",
            service_exe.display()
        ))
    })?;
    if parent.as_os_str().is_empty() {
        return Err(SysError::InvalidInput(format!(
            "service executable '{}' has an empty parent directory",
            service_exe.display()
        )));
    }
    Ok(parent.join(EXPECTED_CLIENT_EXE_NAME))
}

/// Normalizes an absolute Windows drive or UNC path (including `\\?\` and `\\?\UNC\` verbatim
/// forms) into a canonical lowercase representation for security comparisons.
///
/// Returns `None` (fail-closed) for:
/// - relative paths or drive-relative paths (`C:foo`)
/// - traversal or dot segments (`..`, `.`)
/// - empty path segments (double separators `\\`, trailing separators)
/// - raw Win32 device paths (`\\.\...`, `\\?\Volume{...}`, `\\?\GlobalRoot\...`)
/// - Alternate Data Streams (`:` in any segment after the drive root)
/// - trailing dots or whitespace on path segments (Win32 filename normalization spoofing)
/// - embedded NUL characters
#[must_use]
pub fn normalize_windows_path_for_match(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    if raw.starts_with(char::is_whitespace) || raw.ends_with(char::is_whitespace) {
        return None;
    }

    // Reject device paths (`\\.\...`) up front.
    if raw.starts_with(r"\\.\") || raw.starts_with("//./") {
        return None;
    }

    // Strip `\\?\UNC\` (case-insensitive) or `\\?\<Drive>:\`, rejecting other `\\?\` namespaces.
    let (is_unc, rest_owned): (bool, String) =
        if let Some(after_verbatim) = raw.strip_prefix(r"\\?\") {
            if after_verbatim.len() >= 4 && after_verbatim[..4].eq_ignore_ascii_case(r"unc\") {
                (true, after_verbatim[4..].to_string())
            } else {
                let bytes = after_verbatim.as_bytes();
                if bytes.len() >= 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1] == b':'
                    && bytes[2] == b'\\'
                {
                    (false, after_verbatim.to_string())
                } else {
                    // Reject `\\?\Volume{...}`, `\\?\GlobalRoot\...`, etc.
                    return None;
                }
            }
        } else if let Some(after_unc) = raw.strip_prefix(r"\\") {
            (true, after_unc.to_string())
        } else {
            let bytes = raw.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
            {
                (false, raw.to_string())
            } else {
                return None;
            }
        };

    if is_unc {
        let parts: Vec<&str> = rest_owned.split(['\\', '/']).collect();
        // UNC file path requires at least: server, share, filename.
        if parts.len() < 3 {
            return None;
        }
        let mut normalized = String::from(r"\\");
        for (idx, seg) in parts.iter().enumerate() {
            if !is_safe_canonical_segment(seg) {
                return None;
            }
            if idx > 0 {
                normalized.push('\\');
            }
            normalized.push_str(&seg.to_lowercase());
        }
        Some(normalized)
    } else {
        let drive = rest_owned.as_bytes()[0].to_ascii_lowercase() as char;
        let tail = &rest_owned[3..];
        if tail.is_empty() {
            return None;
        }
        let parts: Vec<&str> = tail.split(['\\', '/']).collect();
        let mut normalized = format!("{drive}:");
        for seg in parts {
            if !is_safe_canonical_segment(seg) {
                return None;
            }
            normalized.push('\\');
            normalized.push_str(&seg.to_lowercase());
        }
        Some(normalized)
    }
}

/// Validates a single canonical Windows path segment (no `.`, `..`, empty, ADS `:`, trailing `.`/` `).
fn is_safe_canonical_segment(seg: &str) -> bool {
    if seg.is_empty() || seg == "." || seg == ".." {
        return false;
    }
    if seg.contains(':') {
        return false;
    }
    if seg.ends_with('.') || seg.ends_with(' ') {
        return false;
    }
    true
}

/// Compares `client_path` against `expected_path` using strict canonical Windows path rules.
///
/// When `require_rustmgr_name` is `true`, the final segment must also equal `rustmgr.exe`.
#[must_use]
pub fn paths_match_strict(
    client_path: &Path,
    expected_path: &Path,
    require_rustmgr_name: bool,
) -> bool {
    let (Some(client_str), Some(expected_str)) = (client_path.to_str(), expected_path.to_str())
    else {
        return false;
    };
    let (Some(norm_client), Some(norm_expected)) = (
        normalize_windows_path_for_match(client_str),
        normalize_windows_path_for_match(expected_str),
    ) else {
        return false;
    };
    if require_rustmgr_name {
        let Some(file_name) = norm_client.rsplit('\\').next() else {
            return false;
        };
        if file_name != EXPECTED_CLIENT_EXE_NAME {
            return false;
        }
    }
    norm_client == norm_expected
}

/// Pure predicate checking whether `client_path` is the exact sibling `rustmgr.exe`
/// in the same directory as `service_exe_path`.
#[cfg(test)]
#[must_use]
pub fn is_matching_sibling_client_path(client_path: &Path, service_exe_path: &Path) -> bool {
    let Ok(expected) = resolve_sibling_client_exe(service_exe_path) else {
        return false;
    };
    paths_match_strict(client_path, &expected, true)
}

/// Returns a human-readable protection reason if `(pid, image_name)` refers to a critical
/// Windows process or the helper service itself.
#[must_use]
pub fn protected_process_reason(
    pid: u32,
    image_name: Option<&str>,
    service_pid: u32,
) -> Option<&'static str> {
    if pid <= 4 {
        return Some("critical Windows kernel PID (<= 4)");
    }
    if pid == service_pid {
        return Some("rustmgr helper service itself");
    }
    if let Some(raw_name) = image_name {
        let base = extract_image_basename(raw_name);
        if !base.is_empty()
            && PROTECTED_IMAGE_NAMES
                .iter()
                .any(|&protected| base.eq_ignore_ascii_case(protected))
        {
            return Some("critical Windows system process");
        }
    }
    None
}

/// Returns `true` if the target process is protected and must NOT be terminated,
/// suspended, resumed, reprioritized, or throttled by the helper service.
#[must_use]
pub fn is_protected_system_process(pid: u32, image_name: Option<&str>, service_pid: u32) -> bool {
    protected_process_reason(pid, image_name, service_pid).is_some()
}

/// Extracts the filename component from either a bare process name (`lsass.exe`, `System`)
/// or a full path (`C:\Windows\System32\lsass.exe`).
#[must_use]
fn extract_image_basename(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .map(str::trim)
        .unwrap_or_default()
}

/// Verifies that a mutating process control action is permitted against `pid`.
///
/// Refuses PID `<= 4`, the service's own PID, and all critical Windows system processes
/// (`System`, `Registry`, `smss.exe`, `csrss.exe`, `wininit.exe`, `services.exe`,
/// `lsass.exe`, `winlogon.exe`, etc.).
pub fn ensure_process_action_allowed(pid: u32) -> std::result::Result<(), String> {
    let self_pid = std::process::id();
    if is_protected_system_process(pid, None, self_pid) {
        let reason = protected_process_reason(pid, None, self_pid)
            .unwrap_or("critical Windows system process");
        return Err(format!(
            "refusing action on protected process PID {pid}: {reason}"
        ));
    }

    let image_name = query_process_image_name(pid);
    if is_protected_system_process(pid, image_name.as_deref(), self_pid) {
        let reason = protected_process_reason(pid, image_name.as_deref(), self_pid)
            .unwrap_or("critical Windows system process");
        let label = image_name.as_deref().unwrap_or("<unknown>");
        return Err(format!(
            "refusing action on protected process '{label}' (PID {pid}): {reason}"
        ));
    }
    Ok(())
}

/// Verifies that terminating a process tree rooted at `root_pid` will not touch `root_pid`
/// or any creation-time-verified descendant that is a critical Windows process or this service.
pub fn ensure_process_tree_action_allowed(root_pid: u32) -> std::result::Result<(), String> {
    ensure_process_action_allowed(root_pid)?;

    let Ok(procs) = ProcessCollector::new().collect() else {
        // Root PID already passed direct verification; if snapshot fails, let the action decide.
        return Ok(());
    };

    let mut create_times: HashMap<u32, i64> = HashMap::with_capacity(procs.len());
    let mut names: HashMap<u32, &str> = HashMap::with_capacity(procs.len());
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();

    for p in &procs {
        create_times.insert(p.pid, p.create_time_100ns);
        names.insert(p.pid, p.name.as_str());
    }
    for p in &procs {
        if p.pid != 0
            && p.parent_pid != p.pid
            && let Some(&parent_create) = create_times.get(&p.parent_pid)
            && (parent_create == 0
                || p.create_time_100ns == 0
                || parent_create <= p.create_time_100ns)
        {
            children.entry(p.parent_pid).or_default().push(p.pid);
        }
    }

    let self_pid = std::process::id();
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(root_pid);
    queue.push_back(root_pid);

    while let Some(pid) = queue.pop_front() {
        let name = names.get(&pid).copied();
        if let Some(reason) = protected_process_reason(pid, name, self_pid) {
            let label = name.unwrap_or("<unknown>");
            return Err(format!(
                "refusing process tree termination for PID {root_pid}: descendant '{label}' (PID {pid}) is protected ({reason})"
            ));
        }
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                if visited.insert(kid) {
                    queue.push_back(kid);
                }
            }
        }
    }

    Ok(())
}

/// Queries the executable image name of `pid`, trying `QueryFullProcessImageNameW` first
/// and falling back to `CreateToolhelp32Snapshot` so minimal/PPL processes (`Registry`,
/// `csrss.exe`, `smss.exe`) are reliably identified by name.
#[must_use]
pub fn query_process_image_name(pid: u32) -> Option<String> {
    // SAFETY: Limited read-only query handle.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if let Some(handle) = OwnedHandle::new(raw)
        && let Ok(path) = query_process_image_path_from_handle(&handle, pid)
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
        && !name.is_empty()
    {
        return Some(name.to_string());
    }

    query_process_name_via_toolhelp(pid)
}

fn query_process_name_via_toolhelp(target_pid: u32) -> Option<String> {
    // SAFETY: Standard Win32 process snapshot closed by `OwnedHandle`.
    let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let snap = OwnedHandle::new(raw_snap)?;

    // SAFETY: Zero-initializing `PROCESSENTRY32W` and setting `dwSize` is required by Win32.
    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

    // SAFETY: `snap` is a valid toolhelp snapshot; `entry.dwSize` is properly initialized.
    if unsafe { Process32FirstW(snap.raw(), &mut entry) } == 0 {
        return None;
    }
    loop {
        if entry.th32ProcessID == target_pid {
            let name = from_wide_null(&entry.szExeFile);
            return (!name.is_empty()).then_some(name);
        }
        // SAFETY: Advances iteration over the same valid toolhelp snapshot.
        if unsafe { Process32NextW(snap.raw(), &mut entry) } == 0 {
            return None;
        }
    }
}

fn query_pipe_client_pid(pipe: &OwnedHandle) -> Result<u32> {
    let mut pid = 0u32;
    // SAFETY: `pipe` is a valid connected server-side Named Pipe handle.
    let ok = unsafe { GetNamedPipeClientProcessId(pipe.raw(), &mut pid) };
    if ok == 0 {
        return Err(SysError::last_win32("GetNamedPipeClientProcessId"));
    }
    Ok(pid)
}

fn query_process_image_path_from_handle(proc_handle: &OwnedHandle, pid: u32) -> Result<PathBuf> {
    let mut cap = 512usize;
    loop {
        let mut buf = vec![0u16; cap];
        let mut len = buf.len() as u32;
        // SAFETY: `proc_handle` has `PROCESS_QUERY_LIMITED_INFORMATION`; `buf` has length `len`.
        let ok =
            unsafe { QueryFullProcessImageNameW(proc_handle.raw(), 0, buf.as_mut_ptr(), &mut len) };
        if ok != 0 {
            let used = (len as usize).min(buf.len());
            let decoded = String::from_utf16_lossy(&buf[..used]);
            if decoded.is_empty() {
                return Err(SysError::NotFound {
                    context: format!("empty process image path for PID {pid}"),
                });
            }
            return Ok(PathBuf::from(decoded));
        }
        // SAFETY: Reads thread-local error immediately after `QueryFullProcessImageNameW`.
        let err = unsafe { GetLastError() };
        if err == ERROR_INSUFFICIENT_BUFFER && cap < 32_768 {
            cap *= 2;
            continue;
        }
        return Err(SysError::from_win32(
            err,
            format!("QueryFullProcessImageNameW(pid={pid})"),
        ));
    }
}

fn verify_process_token_integrity(proc_handle: &OwnedHandle, client_pid: u32) -> Result<u32> {
    let mut raw_token = null_mut();
    // SAFETY: `proc_handle` is a valid owned process handle; `raw_token` is valid output storage.
    if unsafe { OpenProcessToken(proc_handle.raw(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return Err(SysError::last_win32(format!(
            "OpenProcessToken(client_pid={client_pid})"
        )));
    }
    let token = OwnedHandle::new(raw_token).ok_or_else(|| SysError::AccessDenied {
        context: format!("OpenProcessToken returned null for client PID {client_pid}"),
    })?;

    // 1. Reject AppContainer sandboxes unconditionally (fail closed if query fails).
    let mut is_app_container = 1u32;
    let mut ret_len = 0u32;
    // SAFETY: `is_app_container` matches `TokenIsAppContainer` (`u32`) layout and size.
    let ok_ac = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenIsAppContainer,
            (&mut is_app_container as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
            &mut ret_len,
        )
    };
    if ok_ac == 0 {
        return Err(SysError::AccessDenied {
            context: format!("failed to query TokenIsAppContainer for client PID {client_pid}"),
        });
    }
    if is_app_container != 0 {
        warn!(
            pid = client_pid,
            "rejected pipe client running inside an AppContainer sandbox"
        );
        return Err(SysError::AccessDenied {
            context: format!("AppContainer client PID {client_pid} is not authorized"),
        });
    }

    // 2. Require Mandatory Integrity Level >= Medium (0x2000).
    let rid = query_token_integrity_rid(&token).ok_or_else(|| SysError::AccessDenied {
        context: format!("failed to query TokenIntegrityLevel for client PID {client_pid}"),
    })?;
    if rid < SECURITY_MANDATORY_MEDIUM_RID as u32 {
        warn!(
            pid = client_pid,
            integrity_rid = format_args!("0x{rid:04X}"),
            "rejected low/untrusted integrity pipe client"
        );
        return Err(SysError::AccessDenied {
            context: format!(
                "client PID {client_pid} integrity level 0x{rid:04X} is below Medium IL"
            ),
        });
    }

    Ok(rid)
}

fn query_token_integrity_rid(token: &OwnedHandle) -> Option<u32> {
    let mut needed = 0u32;
    // SAFETY: Queries required buffer size for `TokenIntegrityLevel`.
    unsafe {
        GetTokenInformation(token.raw(), TokenIntegrityLevel, null_mut(), 0, &mut needed);
    }
    if (needed as usize) < size_of::<TOKEN_MANDATORY_LABEL>() || needed > 64 * 1024 {
        return None;
    }

    let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buf` is 8-byte aligned and at least `needed` bytes long.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }

    // SAFETY: `buf` is 8-byte aligned and populated by `GetTokenInformation`.
    let sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>())).Label.Sid };
    if sid.is_null() {
        return None;
    }
    // SAFETY: `sid` is a valid mandatory integrity SID inside `buf`.
    let count_ptr = unsafe { GetSidSubAuthorityCount(sid) };
    if count_ptr.is_null() {
        return None;
    }
    // SAFETY: `count_ptr` points to the sub-authority count byte of `sid`.
    let count = unsafe { *count_ptr };
    if count == 0 {
        return None;
    }
    // SAFETY: Last sub-authority of an integrity SID is the integrity RID.
    let rid_ptr = unsafe { GetSidSubAuthority(sid, u32::from(count - 1)) };
    if rid_ptr.is_null() {
        return None;
    }
    // SAFETY: `rid_ptr` points to the final `u32` RID inside `sid`.
    Some(unsafe { *rid_ptr })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sys_core::win32::strings::from_wide_ptr;
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION};

    #[test]
    fn service_sddl_is_valid_and_contains_expected_dacl_and_medium_label() {
        let sa = PipeSecurityAttributes::service_default()
            .expect("production SERVICE_PIPE_SDDL must convert cleanly");
        assert!(!sa.as_ptr().is_null());

        let mut wide_out: *mut u16 = null_mut();
        let mut out_len = 0u32;
        // SAFETY: `sa.attrs.lpSecurityDescriptor` is a valid security descriptor owned by `sa`.
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sa.attrs.lpSecurityDescriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                &mut wide_out,
                &mut out_len,
            )
        };
        assert_ne!(ok, 0, "security descriptor round-trip to SDDL must succeed");
        let _guard =
            OwnedLocalAlloc::new(wide_out.cast::<c_void>()).expect("output SDDL buffer non-null");
        // SAFETY: `wide_out` is a NUL-terminated UTF-16 string allocated by Windows.
        let rendered = unsafe { from_wide_ptr(wide_out) };

        assert_eq!(
            SERVICE_PIPE_SDDL,
            "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)S:(ML;;NW;;;ME)"
        );
        assert!(
            rendered.contains("(A;;GA;;;SY)"),
            "missing SYSTEM full-control ACE in {rendered}"
        );
        assert!(
            rendered.contains("(A;;GA;;;BA)"),
            "missing Administrators full-control ACE in {rendered}"
        );
        assert!(
            rendered.contains("(A;;GRGW;;;IU)") || rendered.contains("(A;;GWGR;;;IU)"),
            "missing Interactive Users read/write ACE in {rendered}"
        );
        assert!(
            rendered.contains("(ML;;NW;;;ME)"),
            "missing Medium IL mandatory label in {rendered}"
        );
        // Never allow Everyone (WD), Anonymous (AN), Network (NU), or Authenticated Users (AU).
        for forbidden in [";;;WD)", ";;;AN)", ";;;NU)", ";;;AU)"] {
            assert!(
                !rendered.contains(forbidden),
                "forbidden principal {forbidden} present in SDDL: {rendered}"
            );
        }
    }

    #[test]
    fn invalid_sddl_fails_closed() {
        assert!(PipeSecurityAttributes::from_sddl("NOT_VALID_SDDL").is_err());
    }

    #[test]
    fn protected_system_process_guard_blocks_all_critical_targets_and_self() {
        let svc_pid = 4242;

        // Kernel PIDs <= 4 and self PID
        for pid in [0, 1, 2, 3, 4, svc_pid] {
            assert!(
                is_protected_system_process(pid, None, svc_pid),
                "PID {pid} must be protected"
            );
        }

        // Critical image names (bare, uppercase, full path, mixed slashes)
        for name in [
            "System",
            "SYSTEM",
            "Registry",
            "smss.exe",
            "SMSS.EXE",
            "csrss.exe",
            r"C:\Windows\System32\csrss.exe",
            "wininit.exe",
            "services.exe",
            "lsass.exe",
            r"C:\Windows\System32\LSASS.EXE",
            "lsaiso.exe",
            "winlogon.exe",
            "Memory Compression",
            "Secure System",
            "rustmgr-svc.exe",
            r"C:\Program Files\rustmgr\RUSTMGR-SVC.EXE",
        ] {
            assert!(
                is_protected_system_process(8888, Some(name), svc_pid),
                "image '{name}' must be protected"
            );
        }

        // Normal user applications must be allowed
        for normal in [
            "notepad.exe",
            "chrome.exe",
            r"C:\Windows\System32\calc.exe",
            "rustmgr.exe",
        ] {
            assert!(
                !is_protected_system_process(8888, Some(normal), svc_pid),
                "normal app '{normal}' should not be marked protected"
            );
        }
        assert!(!is_protected_system_process(8888, None, svc_pid));
    }

    #[test]
    fn sibling_rustmgr_path_matching_handles_case_verbatim_unc_and_rejects_traversal() {
        let svc = Path::new(r"C:\Program Files\rustmgr\rustmgr-svc.exe");

        // Exact match, case-insensitive match, verbatim `\\?\` prefix match
        assert!(is_matching_sibling_client_path(
            Path::new(r"C:\Program Files\rustmgr\rustmgr.exe"),
            svc
        ));
        assert!(is_matching_sibling_client_path(
            Path::new(r"c:\program files\RUSTMGR\RUSTMGR.EXE"),
            svc
        ));
        assert!(is_matching_sibling_client_path(
            Path::new(r"\\?\C:\Program Files\rustmgr\rustmgr.exe"),
            svc
        ));
        assert!(is_matching_sibling_client_path(
            Path::new(r"C:\Program Files\rustmgr\rustmgr.exe"),
            Path::new(r"\\?\C:\Program Files\rustmgr\rustmgr-svc.exe")
        ));

        // UNC and `\\?\UNC\` normalization + Unicode directory names
        let unc_svc = Path::new(r"\\fileserver\tools\Папка\rustmgr-svc.exe");
        assert!(is_matching_sibling_client_path(
            Path::new(r"\\FILESERVER\TOOLS\папка\RUSTMGR.EXE"),
            unc_svc
        ));
        assert!(is_matching_sibling_client_path(
            Path::new(r"\\?\UNC\fileserver\tools\Папка\rustmgr.exe"),
            unc_svc
        ));
        assert!(is_matching_sibling_client_path(
            Path::new(r"\\?\unc\fileserver\tools\Папка\rustmgr.exe"),
            Path::new(r"\\?\UNC\fileserver\tools\Папка\rustmgr-svc.exe")
        ));

        // Reject traversal (`..`), dot segments (`.`), other dirs, other names, ADS, device paths
        for rejected in [
            r"C:\Program Files\rustmgr\..\rustmgr\rustmgr.exe",
            r"C:\Program Files\rustmgr\.\rustmgr.exe",
            r"C:\Program Files\other\rustmgr.exe",
            r"C:\Temp\rustmgr.exe",
            r"C:\Program Files\rustmgr\evil.exe",
            r"C:\Program Files\rustmgr\rustmgr-svc.exe",
            r"C:\Program Files\rustmgr\rustmgr.exe.exe",
            r"C:\Program Files\rustmgr\rustmgr.exe.",
            r"C:\Program Files\rustmgr\rustmgr.exe ",
            r"C:\Program Files\rustmgr\rustmgr.exe:stream",
            r"rustmgr.exe",
            r"..\rustmgr\rustmgr.exe",
            r"\\.\C:\Program Files\rustmgr\rustmgr.exe",
            r"\\?\Volume{1234}\Program Files\rustmgr\rustmgr.exe",
        ] {
            assert!(
                !is_matching_sibling_client_path(Path::new(rejected), svc),
                "path '{rejected}' MUST be rejected"
            );
        }
    }

    #[test]
    fn ensure_process_action_allowed_refuses_self_system_and_live_critical_processes() {
        assert!(ensure_process_action_allowed(0).is_err());
        assert!(ensure_process_action_allowed(4).is_err());
        assert!(ensure_process_action_allowed(std::process::id()).is_err());
        assert!(ensure_process_tree_action_allowed(4).is_err());
        assert!(ensure_process_tree_action_allowed(std::process::id()).is_err());

        // Verify live critical Windows processes (even PPL processes like csrss/lsass/services)
        // are detected and refused cleanly without mutating anything.
        if let Ok(procs) = ProcessCollector::new().collect() {
            for critical in [
                "csrss.exe",
                "services.exe",
                "lsass.exe",
                "wininit.exe",
                "smss.exe",
            ] {
                if let Some(p) = procs.iter().find(|p| p.name.eq_ignore_ascii_case(critical)) {
                    assert!(
                        ensure_process_action_allowed(p.pid).is_err(),
                        "live critical process {critical} (PID {}) MUST be refused",
                        p.pid
                    );
                }
            }
        }
    }

    #[test]
    fn verifies_current_process_token_integrity_as_medium_or_higher() {
        let pid = std::process::id();
        // SAFETY: Read-only limited handle to own process.
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        let handle = OwnedHandle::new(raw).expect("OpenProcess on self must succeed");
        let rid = verify_process_token_integrity(&handle, pid)
            .expect("test process should run at Medium IL or higher outside AppContainer");
        assert!(rid >= SECURITY_MANDATORY_MEDIUM_RID as u32);
    }
}
