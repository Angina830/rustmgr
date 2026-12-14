//! Deep Process Inspector ("Process Hacker DNA"):
//! - [`peb`]: 64-bit native & 32-bit WoW64 PEB reader (command line, CWD, environment variables)
//! - [`token`]: Security token inspection (owner, SID, Integrity Level, elevation, AppContainer, privileges)
//! - [`threads`]: Per-PID thread enumeration (TID, CPU%, state/wait reason, `module+offset` start address) + thread actions
//! - [`modules`]: Loaded DLL enumeration + cached `WinVerifyTrust` / Windows Catalog signature verification
//! - [`network`]: IPv4 + IPv6 TCP/UDP socket enumeration and `:PORT` search helpers
//! - [`handles`]: Hang-proof open handle enumeration + "Who locks this file?" (Restart Manager + handle scan)
//! - [`memory_map`]: Virtual address space map (`VirtualQueryEx`, mapped files, RWX / unbacked exec flags)
//! - [`minidump`]: On-demand process `.dmp` export via dynamically loaded `dbghelp.dll`

pub mod handles;
pub mod memory_map;
pub mod minidump;
pub mod modules;
pub mod network;
pub mod peb;
pub mod threads;
pub mod token;

pub use handles::{
    FileLockSource, FileLockerInfo, HandleInfo, HandleScanResult, count_process_handles_by_type,
    enumerate_process_handles, find_file_lockers,
};
pub use memory_map::{
    MAX_MEMORY_REGIONS, MemoryMapResult, MemoryRegionInfo, MemoryRegionState, MemoryRegionType,
    format_page_protection, inspect_memory_map, is_rwx_protection, is_unbacked_exec_region,
};
pub use minidump::{
    DumpKind, DumpResult, default_dump_path, sanitize_dump_name, write_process_minidump,
};
pub use modules::{
    ModuleInfo, SignatureCache, SignatureStatus, clear_signature_cache, enumerate_process_modules,
    global_signature_cache, resolve_address_to_module, verify_file_signature,
};
pub use network::{
    SocketEntry, SocketProtocol, TcpState, enumerate_all_sockets, enumerate_process_sockets,
    find_sockets_by_port, parse_port_query,
};
pub use peb::{PebInfo, inspect_peb, parse_environment_block};
pub use threads::{
    ThreadCpuSample, ThreadInfo, ThreadState, ThreadWaitReason, enumerate_process_threads,
    resume_thread, suspend_thread, terminate_thread,
};
pub use token::{ElevationType, IntegrityLevel, TokenInfo, TokenPrivilege, inspect_token};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::ProcessCollector;
    use std::time::{Duration, Instant};

    #[test]
    fn handles_nonexistent_and_protected_processes_without_panicking_or_hanging() {
        let bogus_pid = 0x7FFF_FFFC;
        assert!(inspect_peb(bogus_pid).is_err());
        assert!(inspect_token(bogus_pid).is_err());
        assert!(enumerate_process_modules(bogus_pid).is_err());
        assert!(enumerate_process_threads(bogus_pid, None, None).is_err());
        assert!(inspect_memory_map(bogus_pid).is_err());
        assert!(enumerate_process_sockets(bogus_pid).is_empty());
        let h = enumerate_process_handles(bogus_pid).expect("bogus PID handle scan returns empty");
        assert_eq!(h.total_handles, 0);

        // System PID 4 must return clean errors / empty data without panicking.
        assert!(inspect_peb(4).unwrap_err().is_access_denied());
        assert!(enumerate_process_modules(4).unwrap_err().is_access_denied());
        assert!(inspect_memory_map(4).unwrap_err().is_access_denied());
        let _ = inspect_token(4);
        let _ = enumerate_process_threads(4, None, None);
        let _ = enumerate_process_sockets(4);

        // If Windows Defender (`MsMpEng.exe`) or `csrss.exe` is running, verify full inspection
        // degrades cleanly with zero crashes and finishes well within budget.
        let mut collector = ProcessCollector::new();
        if let Ok(procs) = collector.collect() {
            for target_name in ["MsMpEng.exe", "csrss.exe"] {
                if let Some(proc) = procs
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(target_name))
                {
                    let start = Instant::now();
                    let _ = inspect_peb(proc.pid);
                    let _ = inspect_token(proc.pid);
                    let _ = enumerate_process_modules(proc.pid);
                    let _ = enumerate_process_threads(proc.pid, None, None);
                    let _ = enumerate_process_sockets(proc.pid);
                    let _ = enumerate_process_handles(proc.pid);
                    assert!(
                        start.elapsed() < Duration::from_secs(3),
                        "inspecting protected process {target_name} took too long: {:?}",
                        start.elapsed()
                    );
                }
            }
        }
    }
}
