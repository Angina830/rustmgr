//! Direct `ntdll.dll` native NTAPI bindings and verified x64 ABI structures.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

use crate::error::{Result, SysError};
use crate::win32::strings::to_wide_null;

// ---- SystemInformationClass constants ----
pub const SYSTEM_PERFORMANCE_INFORMATION_CLASS: u32 = 2;
pub const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
pub const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS: u32 = 8;
pub const SYSTEM_EXTENDED_HANDLE_INFORMATION_CLASS: u32 = 64;
pub const SYSTEM_MEMORY_LIST_INFORMATION_CLASS: u32 = 80;

// ---- ProcessInformationClass constants ----
pub const PROCESS_BASIC_INFORMATION_CLASS: u32 = 0;
pub const PROCESS_WOW64_INFORMATION_CLASS: u32 = 26;
pub const PROCESS_POWER_THROTTLING_STATE_CLASS: u32 = 77;

// ---- ThreadInformationClass constants ----
pub const THREAD_QUERY_SET_WIN32_START_ADDRESS_CLASS: u32 = 9;

// ---- ObjectInformationClass constants ----
pub const OBJECT_NAME_INFORMATION_CLASS: u32 = 1;
pub const OBJECT_TYPE_INFORMATION_CLASS: u32 = 2;
pub const OBJECT_TYPES_INFORMATION_CLASS: u32 = 3;

/// Native `UNICODE_STRING` (16 bytes on x86_64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct UnicodeString {
    pub length: u16,
    pub maximum_length: u16,
    pub buffer: *mut u16,
}

/// Native 32-bit `UNICODE_STRING32` (8 bytes, used inside WoW64 PEB).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct UnicodeString32 {
    pub length: u16,
    pub maximum_length: u16,
    pub buffer: u32,
}

/// Native `CLIENT_ID` (16 bytes on x86_64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ClientId {
    pub unique_process: usize,
    pub unique_thread: usize,
}

/// Native `SYSTEM_PROCESS_INFORMATION` (256 bytes on x86_64 Windows 10/11).
///
/// Followed immediately in memory by `number_of_threads` contiguous
/// [`SystemThreadInformation`] entries.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SystemProcessInformation {
    pub next_entry_offset: u32,
    pub number_of_threads: u32,
    pub working_set_private_size: i64,
    pub hard_fault_count: u32,
    pub number_of_threads_high_watermark: u32,
    pub cycle_time: u64,
    pub create_time: i64,
    pub user_time: i64,
    pub kernel_time: i64,
    pub image_name: UnicodeString,
    pub base_priority: i32,
    pub unique_process_id: usize,
    pub inherited_from_unique_process_id: usize,
    pub handle_count: u32,
    pub session_id: u32,
    pub unique_process_key: usize,
    pub peak_virtual_size: usize,
    pub virtual_size: usize,
    pub page_fault_count: u32,
    pub peak_working_set_size: usize,
    pub working_set_size: usize,
    pub quota_peak_paged_pool_usage: usize,
    pub quota_paged_pool_usage: usize,
    pub quota_peak_non_paged_pool_usage: usize,
    pub quota_non_paged_pool_usage: usize,
    pub pagefile_usage: usize,
    pub peak_pagefile_usage: usize,
    pub private_page_count: usize,
    pub read_operation_count: i64,
    pub write_operation_count: i64,
    pub other_operation_count: i64,
    pub read_transfer_count: i64,
    pub write_transfer_count: i64,
    pub other_transfer_count: i64,
}

/// Native `SYSTEM_THREAD_INFORMATION` (80 bytes on x86_64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SystemThreadInformation {
    pub kernel_time: i64,
    pub user_time: i64,
    pub create_time: i64,
    pub wait_time: u32,
    pub start_address: usize,
    pub client_id: ClientId,
    pub priority: i32,
    pub base_priority: i32,
    pub context_switches: u32,
    pub thread_state: u32,
    pub wait_reason: u32,
}

/// Native `SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION` (48 bytes on x86_64).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProcessorPerformanceInformation {
    pub idle_time: i64,
    pub kernel_time: i64,
    pub user_time: i64,
    pub dpc_time: i64,
    pub interrupt_time: i64,
    pub interrupt_count: u32,
}

/// Native `SYSTEM_HANDLE_TABLE_ENTRY_INFO_EX` (40 bytes on x86_64).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SystemHandleTableEntryInfoEx {
    pub object: usize,
    pub unique_process_id: usize,
    pub handle_value: usize,
    pub granted_access: u32,
    pub creator_back_trace_index: u16,
    pub object_type_index: u16,
    pub handle_attributes: u32,
    pub reserved: u32,
}

/// Header of `SYSTEM_HANDLE_INFORMATION_EX` (16 bytes on x86_64),
/// immediately followed by `number_of_handles` entries of [`SystemHandleTableEntryInfoEx`].
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SystemHandleInformationExHeader {
    pub number_of_handles: usize,
    pub reserved: usize,
}

/// Native `PROCESS_BASIC_INFORMATION` (48 bytes on x86_64).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessBasicInformation {
    pub exit_status: i32,
    pub peb_base_address: usize,
    pub affinity_mask: usize,
    pub base_priority: i32,
    pub unique_process_id: usize,
    pub inherited_from_unique_process_id: usize,
}

/// Native `OBJECT_NAME_INFORMATION` header (`UNICODE_STRING` followed by inline UTF-16 buffer).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ObjectNameInformation {
    pub name: UnicodeString,
}

/// Native `OBJECT_TYPE_INFORMATION` prefix (we only read `type_name`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ObjectTypeInformation {
    pub type_name: UnicodeString,
    pub total_number_of_objects: u32,
    pub total_number_of_handles: u32,
    pub total_paged_pool_usage: u32,
    pub total_non_paged_pool_usage: u32,
    pub total_name_pool_usage: u32,
    pub total_handle_table_usage: u32,
    pub high_water_number_of_objects: u32,
    pub high_water_number_of_handles: u32,
    pub high_water_paged_pool_usage: u32,
    pub high_water_non_paged_pool_usage: u32,
    pub high_water_name_pool_usage: u32,
    pub high_water_handle_table_usage: u32,
    pub invalid_attributes: u32,
    pub generic_mapping: [u32; 4],
    pub valid_access_mask: u32,
    pub security_required: u8,
    pub maintain_handle_count: u8,
    pub type_index: u8,
    pub reserved_byte: i8,
    pub pool_type: u32,
    pub default_paged_pool_charge: u32,
    pub default_non_paged_pool_charge: u32,
}

/// Native `SYSTEM_MEMORY_LIST_INFORMATION` (partial — counts in pages).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemMemoryListInformation {
    pub zero_page_count: usize,
    pub free_page_count: usize,
    pub modified_page_count: usize,
    pub modified_no_write_page_count: usize,
    pub bad_page_count: usize,
    pub page_count_by_priority: [usize; 8],
    pub repurposed_pages_by_priority: [usize; 8],
    pub modified_page_count_page_file: usize,
}

/// Function pointer table dynamically resolved once from `ntdll.dll`.
#[allow(non_snake_case)]
pub struct NtApi {
    pub NtQuerySystemInformation: unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32,
    pub NtQueryInformationProcess:
        unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32,
    pub NtQueryInformationThread:
        unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32,
    pub NtQueryObject: unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32,
    pub NtSuspendProcess: unsafe extern "system" fn(HANDLE) -> i32,
    pub NtResumeProcess: unsafe extern "system" fn(HANDLE) -> i32,
}

static NT_API: OnceLock<std::result::Result<NtApi, String>> = OnceLock::new();

/// Resolves and returns the process-wide `ntdll.dll` function table.
pub fn ntapi() -> Result<&'static NtApi> {
    let res = NT_API.get_or_init(|| {
        let wide = to_wide_null("ntdll.dll");
        // SAFETY: `ntdll.dll` is always mapped in every Windows user-mode process.
        let module = unsafe { GetModuleHandleW(wide.as_ptr()) };
        if module.is_null() {
            return Err("GetModuleHandleW(ntdll.dll) returned null".to_string());
        }

        macro_rules! load_fn {
            ($name:literal, $ty:ty) => {{
                let cname = concat!($name, "\0");
                // SAFETY: `module` is valid `ntdll.dll`; `cname` is NUL-terminated ASCII.
                let proc = unsafe { GetProcAddress(module, cname.as_ptr()) };
                let Some(proc) = proc else {
                    return Err(format!("ntdll export '{}' not found", $name));
                };
                // SAFETY: Signature matches the documented Windows `ntdll.dll` ABI.
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(proc) }
            }};
        }

        Ok(NtApi {
            NtQuerySystemInformation: load_fn!(
                "NtQuerySystemInformation",
                unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32
            ),
            NtQueryInformationProcess: load_fn!(
                "NtQueryInformationProcess",
                unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32
            ),
            NtQueryInformationThread: load_fn!(
                "NtQueryInformationThread",
                unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32
            ),
            NtQueryObject: load_fn!(
                "NtQueryObject",
                unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32
            ),
            NtSuspendProcess: load_fn!(
                "NtSuspendProcess",
                unsafe extern "system" fn(HANDLE) -> i32
            ),
            NtResumeProcess: load_fn!("NtResumeProcess", unsafe extern "system" fn(HANDLE) -> i32),
        })
    });

    res.as_ref()
        .map_err(|msg| SysError::InvalidInput(msg.clone()))
}

/// Checks whether an `NTSTATUS` represents success (`>= 0`).
#[inline]
#[must_use]
pub const fn nt_success(status: i32) -> bool {
    status >= 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn x64_ntapi_struct_layouts_match_windows_abi() {
        assert_eq!(size_of::<UnicodeString>(), 16);
        assert_eq!(size_of::<UnicodeString32>(), 8);
        assert_eq!(size_of::<ClientId>(), 16);
        assert_eq!(size_of::<SystemProcessInformation>(), 0x100);
        assert_eq!(offset_of!(SystemProcessInformation, create_time), 0x20);
        assert_eq!(offset_of!(SystemProcessInformation, image_name), 0x38);
        assert_eq!(
            offset_of!(SystemProcessInformation, unique_process_id),
            0x50
        );
        assert_eq!(
            offset_of!(SystemProcessInformation, inherited_from_unique_process_id),
            0x58
        );
        assert_eq!(offset_of!(SystemProcessInformation, handle_count), 0x60);
        assert_eq!(offset_of!(SystemProcessInformation, working_set_size), 0x90);
        assert_eq!(
            offset_of!(SystemProcessInformation, private_page_count),
            0xC8
        );
        assert_eq!(
            offset_of!(SystemProcessInformation, read_transfer_count),
            0xE8
        );
        assert_eq!(
            offset_of!(SystemProcessInformation, other_transfer_count),
            0xF8
        );

        assert_eq!(size_of::<SystemThreadInformation>(), 0x50);
        assert_eq!(offset_of!(SystemThreadInformation, start_address), 0x20);
        assert_eq!(offset_of!(SystemThreadInformation, client_id), 0x28);
        assert_eq!(offset_of!(SystemThreadInformation, thread_state), 0x44);
        assert_eq!(offset_of!(SystemThreadInformation, wait_reason), 0x48);

        assert_eq!(size_of::<SystemProcessorPerformanceInformation>(), 0x30);
        assert_eq!(size_of::<SystemHandleTableEntryInfoEx>(), 0x28);
        assert_eq!(size_of::<SystemHandleInformationExHeader>(), 0x10);
        assert_eq!(size_of::<ProcessBasicInformation>(), 0x30);
    }

    #[test]
    fn resolves_ntdll_exports() {
        let api = ntapi().expect("ntdll.dll exports should resolve");
        let _ = api.NtQuerySystemInformation as usize;
    }
}
