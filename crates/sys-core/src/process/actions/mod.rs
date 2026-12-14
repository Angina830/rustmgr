//! Process control actions: Kill, Kill Process Tree, Suspend/Resume, Priority,
//! CPU Affinity, Efficiency Mode (EcoQoS), and Open File Location.

mod lifecycle;
mod scheduling;
mod shell;
#[cfg(test)]
mod tests;

pub use lifecycle::{
    KillTreeReport, is_windows_explorer, kill_process, kill_process_tree, restart_explorer,
    restart_process, resume_process, suspend_process,
};
pub use scheduling::{
    get_affinity, get_efficiency_mode, get_priority, set_affinity, set_efficiency_mode,
    set_priority,
};
pub use shell::{
    compute_file_sha256, expand_env_vars, google_process_search_url, open_file_location,
    open_file_properties, open_url_in_browser, parse_shell_command_exe, run_new_task,
    set_current_process_windows_topmost, split_command_line, virustotal_file_url,
};

#[cfg(test)]
#[allow(unused_imports)]
mod test_imports {
    pub use crate::error::{Result, SysError};
    pub(super) use crate::process::collector::{collect_pid_relations, is_efficiency_mode_enabled};
    pub use crate::process::types::{ProcessAffinity, ProcessPriority};
    pub use crate::win32::handle::{OwnedHandle, OwnedRegKey};
    pub use crate::win32::ntapi::{nt_success, ntapi};
    pub use crate::win32::strings::{from_wide_null, to_wide_null};
    pub use rustc_hash::{FxHashMap, FxHashSet};
    pub use std::ffi::c_void;
    pub use std::mem::{size_of, zeroed};
    pub use std::path::{Path, PathBuf};
    pub use std::process::Command;
    pub use std::ptr::{null, null_mut};
    pub use std::time::Duration;
    pub use windows_sys::Win32::Foundation::{HWND, LPARAM, S_FALSE, S_OK};
    pub use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALGORITHM,
        BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
        BCryptHashData, BCryptOpenAlgorithmProvider,
    };
    pub use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    pub use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ,
        RegOpenKeyExW, RegQueryValueExW,
    };
    pub use windows_sys::Win32::System::Threading::{
        CreateProcessW, GetPriorityClass, GetProcessAffinityMask, OpenProcess, PROCESS_INFORMATION,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SUSPEND_RESUME,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, ProcessPowerThrottling, STARTUPINFOW,
        SetPriorityClass, SetProcessAffinityMask, SetProcessInformation, TerminateProcess,
        WaitForSingleObject,
    };
    pub use windows_sys::Win32::UI::Shell::{
        SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW,
    };
    pub use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowThreadProcessId,
        HWND_NOTOPMOST, HWND_TOPMOST, IsWindowVisible, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    pub use windows_sys::core::BOOL;
}
