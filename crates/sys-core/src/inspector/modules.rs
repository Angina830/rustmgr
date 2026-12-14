//! Loaded module (DLL/EXE) enumeration and cached Authenticode / Windows Catalog
//! digital signature verification (`WinVerifyTrust` + `CryptCATAdmin*`).

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::{Duration, UNIX_EPOCH};

use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{
    ERROR_BAD_LENGTH, GENERIC_READ, GetLastError, HANDLE, HMODULE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows_sys::Win32::Security::Cryptography::{
    CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW,
};
use windows_sys::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE,
    WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
    WTD_UI_NONE, WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain,
    WTHelperProvDataFromStateData, WinVerifyTrust,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, SetFilePointerEx,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32EnumProcessModulesEx, K32GetModuleFileNameExW, K32GetModuleInformation, LIST_MODULES_ALL,
    MODULEINFO,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};

use crate::error::{Result, SysError};
use crate::win32::handle::OwnedHandle;
use crate::win32::strings::{from_wide_null, to_wide_null};

const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;
const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B_0001u32 as i32;
const TRUST_E_SUBJECT_FORM_UNKNOWN: i32 = 0x800B_0003u32 as i32;
const TRUST_E_SUBJECT_NOT_TRUSTED: i32 = 0x800B_0004u32 as i32;
const TRUST_E_EXPLICIT_DISTRUST: i32 = 0x800B_0111u32 as i32;
const CERT_E_EXPIRED: i32 = 0x800B_0101u32 as i32;
const CERT_E_UNTRUSTEDROOT: i32 = 0x800B_0109u32 as i32;
const CERT_E_REVOKED: i32 = 0x800B_010Cu32 as i32;
const CRYPT_E_SECURITY_SETTINGS: i32 = 0x8009_2026u32 as i32;

const MAX_SIGNATURE_CACHE_ENTRIES: usize = 512;

/// Digital signature verification outcome for a loaded executable or DLL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SignatureStatus {
    /// Signature verification has not completed yet (queued in background).
    #[default]
    Pending,
    /// Valid Authenticode (embedded) or Windows Catalog (`.cat`) signature.
    Verified {
        /// Common / display name of the leaf signing certificate (e.g. `"Microsoft Windows"`).
        signer: Option<String>,
        /// `true` if verified via a Windows system catalog rather than an embedded signature.
        catalog_signed: bool,
    },
    /// No Authenticode or catalog signature present.
    Unsigned,
    /// Signature present but untrusted, expired, revoked, or tampered.
    Untrusted { reason: String },
    /// File could not be read or verified.
    Error(String),
}

/// Metadata for a single module (EXE/DLL) loaded into a process's address space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleInfo {
    /// Short module filename (e.g. `ntdll.dll`).
    pub name: String,
    /// Full filesystem path on disk.
    pub path: PathBuf,
    /// Base virtual address in the target process.
    pub base_address: u64,
    /// Mapped image size in bytes.
    pub size_bytes: u64,
    /// Digital signature status (populated from cache immediately or verified asynchronously).
    pub signature: SignatureStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SigCacheKey {
    path_lower: String,
    file_len: u64,
    modified_secs: u64,
}

impl SigCacheKey {
    fn from_path(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let modified_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        Some(Self {
            path_lower: path.to_string_lossy().to_lowercase(),
            file_len: meta.len(),
            modified_secs,
        })
    }
}

/// Process-wide cache of `WinVerifyTrust` / catalog signature checks keyed by `(path, len, mtime)`.
pub struct SignatureCache {
    entries: RwLock<FxHashMap<SigCacheKey, SignatureStatus>>,
}

impl SignatureCache {
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: RwLock::new(FxHashMap::default()),
        }
    }

    /// Returns a cached [`SignatureStatus`] without touching crypto APIs if already verified.
    #[must_use]
    pub fn get(&self, path: &Path) -> Option<SignatureStatus> {
        let entries = self.entries.read();
        if entries.is_empty() {
            return None;
        }
        let key = SigCacheKey::from_path(path)?;
        entries.get(&key).cloned()
    }

    /// Returns the cached status or runs offline `WinVerifyTrust` + catalog verification and caches it.
    #[must_use]
    pub fn verify_or_cached(&self, path: &Path) -> SignatureStatus {
        let Some(key) = SigCacheKey::from_path(path) else {
            return SignatureStatus::Error("file unavailable".to_string());
        };
        if let Some(hit) = self.entries.read().get(&key) {
            return hit.clone();
        }
        let status = verify_file_signature(path);
        let mut guard = self.entries.write();
        if guard.len() >= MAX_SIGNATURE_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, status.clone());
        status
    }

    /// Clears all cached signature entries and shrinks the backing map to zero capacity.
    pub fn clear(&self) {
        let mut guard = self.entries.write();
        guard.clear();
        guard.shrink_to_fit();
    }
}

impl Default for SignatureCache {
    fn default() -> Self {
        Self::new()
    }
}

static GLOBAL_SIGNATURE_CACHE: OnceLock<SignatureCache> = OnceLock::new();

/// Returns the global process-wide [`SignatureCache`].
#[must_use]
pub fn global_signature_cache() -> &'static SignatureCache {
    GLOBAL_SIGNATURE_CACHE.get_or_init(SignatureCache::new)
}

/// Clears the global [`SignatureCache`] (if initialized) and shrinks its backing storage.
pub fn clear_signature_cache() {
    if let Some(cache) = GLOBAL_SIGNATURE_CACHE.get() {
        cache.clear();
    }
}

/// Enumerates loaded modules (64-bit and 32-bit WoW64) for `pid`.
///
/// Populates [`ModuleInfo::signature`] from the global [`SignatureCache`] when already cached
/// and leaves uncached entries as [`SignatureStatus::Pending`] so callers can render the DLL list
/// immediately and verify signatures asynchronously off the UI thread.
pub fn enumerate_process_modules(pid: u32) -> Result<Vec<ModuleInfo>> {
    if pid <= 4 {
        return Err(SysError::AccessDenied {
            context: format!("kernel PID {pid} has no user-mode module list"),
        });
    }

    match enumerate_via_toolhelp(pid) {
        Ok(modules) if !modules.is_empty() => Ok(modules),
        toolhelp_res => match enumerate_via_psapi(pid) {
            Ok(modules) if !modules.is_empty() => Ok(modules),
            psapi_res => toolhelp_res.or(psapi_res),
        },
    }
}

fn enumerate_via_toolhelp(pid: u32) -> Result<Vec<ModuleInfo>> {
    let flags = TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32;
    let mut snapshot = None;
    let mut last_err = 0u32;

    // Toolhelp can transiently return `ERROR_BAD_LENGTH` while the target process loads a DLL.
    for _ in 0..6 {
        // SAFETY: Standard Win32 Toolhelp snapshot request.
        let raw = unsafe { CreateToolhelp32Snapshot(flags, pid) };
        if let Some(handle) = OwnedHandle::new(raw) {
            snapshot = Some(handle);
            break;
        }
        // SAFETY: Reads thread-local Win32 error code.
        last_err = unsafe { GetLastError() };
        if last_err == ERROR_BAD_LENGTH {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        break;
    }

    let Some(snap) = snapshot else {
        return Err(SysError::from_win32(
            last_err,
            format!("CreateToolhelp32Snapshot(SNAPMODULE, pid={pid})"),
        ));
    };

    let cache = global_signature_cache();
    let mut entry: MODULEENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<MODULEENTRY32W>() as u32;

    // SAFETY: `entry.dwSize` is initialized to `size_of::<MODULEENTRY32W>()`.
    if unsafe { Module32FirstW(snap.raw(), &mut entry) } == 0 {
        return Err(SysError::last_win32(format!("Module32FirstW(pid={pid})")));
    }

    let mut modules = Vec::with_capacity(64);
    loop {
        let name = from_wide_null(&entry.szModule);
        let path_str = from_wide_null(&entry.szExePath);
        let path = normalize_module_path(&path_str);
        let signature = cache.get(&path).unwrap_or(SignatureStatus::Pending);

        modules.push(ModuleInfo {
            name: if name.is_empty() {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path_str.clone())
            } else {
                name
            },
            path,
            base_address: entry.modBaseAddr as u64,
            size_bytes: u64::from(entry.modBaseSize),
            signature,
        });

        // SAFETY: `entry.dwSize` remains valid.
        if unsafe { Module32NextW(snap.raw(), &mut entry) } == 0 {
            break;
        }
    }

    sort_and_dedup_modules(&mut modules);
    Ok(modules)
}

fn enumerate_via_psapi(pid: u32) -> Result<Vec<ModuleInfo>> {
    // SAFETY: Read-only query + VM read handle for `K32EnumProcessModulesEx`.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
    let handle = OwnedHandle::new(raw).ok_or_else(|| {
        SysError::last_win32(format!("OpenProcess(QUERY_INFO|VM_READ, pid={pid})"))
    })?;

    let mut handles: Vec<HMODULE> = vec![null_mut(); 256];
    let mut needed = 0u32;
    for _ in 0..4 {
        let cb = (handles.len() * size_of::<HMODULE>()) as u32;
        // SAFETY: `handles` is valid writable array of `HMODULE`.
        let ok = unsafe {
            K32EnumProcessModulesEx(
                handle.raw(),
                handles.as_mut_ptr(),
                cb,
                &mut needed,
                LIST_MODULES_ALL,
            )
        };
        if ok == 0 {
            return Err(SysError::last_win32(format!(
                "K32EnumProcessModulesEx(pid={pid})"
            )));
        }
        let count = (needed as usize) / size_of::<HMODULE>();
        if count <= handles.len() {
            handles.truncate(count);
            break;
        }
        handles.resize(count.min(8192), null_mut());
    }

    let cache = global_signature_cache();
    let mut path_buf = vec![0u16; 1024];
    let mut modules = Vec::with_capacity(handles.len());

    for hmod in handles {
        if hmod.is_null() {
            continue;
        }
        // SAFETY: `path_buf` has capacity `path_buf.len()` UTF-16 code units.
        let chars = unsafe {
            K32GetModuleFileNameExW(
                handle.raw(),
                hmod,
                path_buf.as_mut_ptr(),
                path_buf.len() as u32,
            )
        };
        let path_str = if chars > 0 {
            from_wide_null(&path_buf[..(chars as usize).min(path_buf.len())])
        } else {
            String::new()
        };
        let path = normalize_module_path(&path_str);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("0x{:X}", hmod as usize));

        let mut mod_info = MODULEINFO::default();
        // SAFETY: `mod_info` has exact size `size_of::<MODULEINFO>()`.
        let got_info = unsafe {
            K32GetModuleInformation(
                handle.raw(),
                hmod,
                &mut mod_info,
                size_of::<MODULEINFO>() as u32,
            )
        } != 0;

        let base_address = if got_info && !mod_info.lpBaseOfDll.is_null() {
            mod_info.lpBaseOfDll as u64
        } else {
            hmod as u64
        };
        let size_bytes = if got_info {
            u64::from(mod_info.SizeOfImage)
        } else {
            0
        };
        let signature = if path_str.is_empty() {
            SignatureStatus::Error("path unavailable".to_string())
        } else {
            cache.get(&path).unwrap_or(SignatureStatus::Pending)
        };

        modules.push(ModuleInfo {
            name,
            path,
            base_address,
            size_bytes,
            signature,
        });
    }

    sort_and_dedup_modules(&mut modules);
    Ok(modules)
}

/// Normalizes NT-prefixed module paths (`\??\C:\...`, `\SystemRoot\...`, `\\?\C:\...`)
/// into standard Win32 paths so metadata & `WinVerifyTrust` lookups always succeed.
fn normalize_module_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed
        .as_bytes()
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case(br"\??\unc\"))
    {
        return PathBuf::from(format!(r"\\{}", &trimmed[8..]));
    }
    if let Some(rest) = trimmed.strip_prefix(r"\??\") {
        return PathBuf::from(rest);
    }
    if trimmed
        .as_bytes()
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case(br"\\?\unc\"))
    {
        return PathBuf::from(format!(r"\\{}", &trimmed[8..]));
    }
    if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    if trimmed
        .as_bytes()
        .get(..12)
        .is_some_and(|p| p.eq_ignore_ascii_case(br"\systemroot\"))
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let root_trimmed = root.trim_end_matches('\\');
        return PathBuf::from(format!(r"{root_trimmed}\{}", &trimmed[12..]));
    }
    PathBuf::from(trimmed)
}

/// Sorts modules by ascending `base_address` and removes duplicate mappings at identical base
/// addresses (common on 32-bit WoW64 processes when `TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32`
/// returns the main executable in both the 64-bit and 32-bit module lists).
fn sort_and_dedup_modules(modules: &mut Vec<ModuleInfo>) {
    modules.sort_by(|a, b| {
        a.base_address
            .cmp(&b.base_address)
            .then_with(|| b.size_bytes.cmp(&a.size_bytes))
            .then_with(|| b.path.as_os_str().len().cmp(&a.path.as_os_str().len()))
    });
    modules.dedup_by_key(|m| m.base_address);
}

/// Resolves a virtual address inside a process to `module.dll+0xOFFSET` using `modules`
/// (which should be sorted by `base_address` ascending, though a fallback scan also handles unsorted).
#[must_use]
pub fn resolve_address_to_module(address: u64, modules: &[ModuleInfo]) -> Option<String> {
    if address == 0 || modules.is_empty() {
        return None;
    }
    // Fast binary search on `base_address` (modules returned by `enumerate_process_modules` are sorted).
    let idx = modules.partition_point(|m| m.base_address <= address);
    if idx > 0 {
        let cand = &modules[idx - 1];
        if let Some(end) = cand.base_address.checked_add(cand.size_bytes)
            && address >= cand.base_address
            && address < end
        {
            return Some(format_module_offset(
                &cand.name,
                address - cand.base_address,
            ));
        }
    }
    // Defensive linear fallback in case caller passed an unsorted slice.
    for m in modules {
        if let Some(end) = m.base_address.checked_add(m.size_bytes)
            && address >= m.base_address
            && address < end
        {
            return Some(format_module_offset(&m.name, address - m.base_address));
        }
    }
    None
}

fn format_module_offset(name: &str, offset: u64) -> String {
    if offset == 0 {
        name.to_string()
    } else {
        format!("{name}+0x{offset:X}")
    }
}

/// Verifies the digital signature of `path` offline (no network CRL/OCSP fetches),
/// checking both embedded Authenticode signatures and Windows System Catalog (`.cat`) files.
#[must_use]
pub fn verify_file_signature(path: &Path) -> SignatureStatus {
    if !path.exists() {
        return SignatureStatus::Error("file not found".to_string());
    }
    let wide_path = to_wide_null(path);

    // Pass 1: Embedded Authenticode signature via `WinVerifyTrust(WTD_CHOICE_FILE)`.
    let (embedded_status, embedded_signer) = verify_embedded(&wide_path);
    if embedded_status == 0 {
        return SignatureStatus::Verified {
            signer: embedded_signer,
            catalog_signed: false,
        };
    }

    // Pass 2: If no embedded signature, check Windows Catalog files (`.cat`) — standard for
    // core Windows OS binaries such as `ntdll.dll`, `kernel32.dll`, `cmd.exe`.
    if matches!(
        embedded_status,
        TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN
    ) {
        if let Some(cat_result) = verify_via_catalog(&wide_path) {
            return cat_result;
        }
        return SignatureStatus::Unsigned;
    }

    map_trust_error(embedded_status)
}

fn verify_embedded(wide_path: &[u16]) -> (i32, Option<String>) {
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide_path.as_ptr(),
        hFile: null_mut(),
        pgKnownSubject: null_mut(),
    };
    let mut wtd = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        pPolicyCallbackData: null_mut(),
        pSIPClientData: null_mut(),
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        hWVTStateData: null_mut(),
        pwszURLReference: null_mut(),
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        dwUIContext: 0,
        pSignatureSettings: null_mut(),
    };

    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `wtd` and `file_info` remain live across both `VERIFY` and `CLOSE` calls.
    let status = unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut action,
            (&mut wtd as *mut WINTRUST_DATA).cast::<c_void>(),
        )
    };
    let signer = if status == 0 {
        extract_signer_from_state(wtd.hWVTStateData)
    } else {
        None
    };

    // Always close `hWVTStateData` to release provider allocations.
    wtd.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: Paired cleanup for `WTD_STATEACTION_VERIFY` above.
    unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut action,
            (&mut wtd as *mut WINTRUST_DATA).cast::<c_void>(),
        );
    }

    (status, signer)
}

fn verify_via_catalog(wide_path: &[u16]) -> Option<SignatureStatus> {
    // SAFETY: Open file read-only with full sharing so locked system binaries can still be hashed.
    let raw_file = unsafe {
        CreateFileW(
            wide_path.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    let file_handle = OwnedHandle::new(raw_file)?;

    // Try SHA256 catalog database first (Windows 8+/10/11 standard), then SHA1 fallback.
    let sha256_wide = to_wide_null("SHA256");
    let mut first_error: Option<SignatureStatus> = None;
    for algo_ptr in [sha256_wide.as_ptr(), null()] {
        // SAFETY: Reset file pointer to byte 0 before hashing so fallback passes never read at EOF.
        unsafe {
            SetFilePointerEx(file_handle.raw(), 0, null_mut(), FILE_BEGIN);
        }
        if let Some(status) = verify_via_catalog_algo(wide_path, file_handle.raw(), algo_ptr) {
            if matches!(status, SignatureStatus::Verified { .. }) {
                return Some(status);
            }
            if first_error.is_none() {
                first_error = Some(status);
            }
        }
    }
    first_error
}

fn verify_via_catalog_algo(
    wide_path: &[u16],
    file_handle: HANDLE,
    hash_algo: *const u16,
) -> Option<SignatureStatus> {
    let mut cat_admin: isize = 0;
    // SAFETY: Acquires a catalog admin context for the requested hash algorithm.
    let ok = unsafe { CryptCATAdminAcquireContext2(&mut cat_admin, null(), hash_algo, null(), 0) };
    if ok == 0 || cat_admin == 0 {
        return None;
    }

    struct CatAdminGuard(isize);
    impl Drop for CatAdminGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: Releases context acquired by `CryptCATAdminAcquireContext2`.
                unsafe {
                    CryptCATAdminReleaseContext(self.0, 0);
                }
            }
        }
    }
    let admin = CatAdminGuard(cat_admin);

    let mut hash_len = 0u32;
    // SAFETY: Queries required hash length for `file_handle`.
    unsafe {
        CryptCATAdminCalcHashFromFileHandle2(admin.0, file_handle, &mut hash_len, null_mut(), 0);
    }
    if hash_len == 0 || hash_len > 256 {
        return None;
    }

    let mut hash = vec![0u8; hash_len as usize];
    // SAFETY: `hash` has exact length `hash_len`.
    if unsafe {
        CryptCATAdminCalcHashFromFileHandle2(
            admin.0,
            file_handle,
            &mut hash_len,
            hash.as_mut_ptr(),
            0,
        )
    } == 0
    {
        return None;
    }
    hash.truncate(hash_len as usize);

    let mut tag_hex = String::with_capacity(hash.len() * 2);
    for b in &hash {
        use std::fmt::Write as _;
        let _ = write!(&mut tag_hex, "{b:02X}");
    }
    let wide_tag = to_wide_null(&tag_hex);

    // Enumerate all catalogs containing `hash` so a superseded/expired catalog never masks a
    // valid current Windows catalog. Passing a prior handle via `&mut prev_cat` transfers
    // ownership to `CryptCATAdminEnumCatalogFromHash` (which releases it internally even when
    // returning 0); `unconsumed_cat` tracks only a live handle not yet passed back to Windows.
    let mut unconsumed_cat: isize = 0;
    let mut first_err: Option<SignatureStatus> = None;
    for _ in 0..16 {
        let mut prev_cat = unconsumed_cat;
        unconsumed_cat = 0;
        // SAFETY: Enumerates next matching catalog containing `hash`; consumes & frees `prev_cat`.
        let cat_ctx = unsafe {
            CryptCATAdminEnumCatalogFromHash(
                admin.0,
                hash.as_ptr(),
                hash.len() as u32,
                0,
                &mut prev_cat,
            )
        };
        if cat_ctx == 0 {
            break;
        }
        unconsumed_cat = cat_ctx;

        let mut cat_info = CATALOG_INFO {
            cbStruct: size_of::<CATALOG_INFO>() as u32,
            wszCatalogFile: [0u16; 260],
        };
        // SAFETY: `cat_info.cbStruct` is initialized properly.
        if unsafe { CryptCATCatalogInfoFromContext(cat_ctx, &mut cat_info, 0) } == 0 {
            continue;
        }

        let mut wci = WINTRUST_CATALOG_INFO {
            cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
            dwCatalogVersion: 0,
            pcwszCatalogFilePath: cat_info.wszCatalogFile.as_ptr(),
            pcwszMemberTag: wide_tag.as_ptr(),
            pcwszMemberFilePath: wide_path.as_ptr(),
            hMemberFile: file_handle,
            pbCalculatedFileHash: hash.as_mut_ptr(),
            cbCalculatedFileHash: hash.len() as u32,
            pcCatalogContext: null_mut(),
            hCatAdmin: admin.0,
        };
        let mut wtd = WINTRUST_DATA {
            cbStruct: size_of::<WINTRUST_DATA>() as u32,
            pPolicyCallbackData: null_mut(),
            pSIPClientData: null_mut(),
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_CATALOG,
            Anonymous: WINTRUST_DATA_0 { pCatalog: &mut wci },
            dwStateAction: WTD_STATEACTION_VERIFY,
            hWVTStateData: null_mut(),
            pwszURLReference: null_mut(),
            dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
            dwUIContext: 0,
            pSignatureSettings: null_mut(),
        };

        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        // SAFETY: All pointers in `wci` and `wtd` remain live across `VERIFY` and `CLOSE`.
        let status = unsafe {
            WinVerifyTrust(
                INVALID_HANDLE_VALUE,
                &mut action,
                (&mut wtd as *mut WINTRUST_DATA).cast::<c_void>(),
            )
        };
        let signer = if status == 0 {
            extract_signer_from_state(wtd.hWVTStateData)
        } else {
            None
        };

        wtd.dwStateAction = WTD_STATEACTION_CLOSE;
        // SAFETY: Paired cleanup for `WTD_STATEACTION_VERIFY`.
        unsafe {
            WinVerifyTrust(
                INVALID_HANDLE_VALUE,
                &mut action,
                (&mut wtd as *mut WINTRUST_DATA).cast::<c_void>(),
            );
        }

        if status == 0 {
            // SAFETY: Returning early — release `unconsumed_cat` explicitly.
            unsafe {
                CryptCATAdminReleaseCatalogContext(admin.0, unconsumed_cat, 0);
            }
            return Some(SignatureStatus::Verified {
                signer,
                catalog_signed: true,
            });
        }

        if first_err.is_none() {
            first_err = Some(map_trust_error(status));
        }
    }

    if unconsumed_cat != 0 {
        // SAFETY: Loop capped at 16 iterations while holding a live unconsumed handle — release it.
        unsafe {
            CryptCATAdminReleaseCatalogContext(admin.0, unconsumed_cat, 0);
        }
    }
    first_err
}

fn extract_signer_from_state(state_data: HANDLE) -> Option<String> {
    if state_data.is_null() {
        return None;
    }
    // SAFETY: `state_data` is a live `hWVTStateData` from a succeeded `WTD_STATEACTION_VERIFY`.
    let prov_data = unsafe { WTHelperProvDataFromStateData(state_data) };
    if prov_data.is_null() {
        return None;
    }
    // SAFETY: `prov_data` is non-null; requesting primary signer index 0.
    let signer = unsafe { WTHelperGetProvSignerFromChain(prov_data, 0, 0, 0) };
    if signer.is_null() {
        return None;
    }
    // SAFETY: `signer` is non-null; requesting leaf certificate index 0.
    let cert = unsafe { WTHelperGetProvCertFromChain(signer, 0) };
    if cert.is_null() {
        return None;
    }
    // SAFETY: `cert` points to a valid `CRYPT_PROVIDER_CERT`.
    let p_cert = unsafe { (*cert).pCert };
    if p_cert.is_null() {
        return None;
    }
    let mut name_buf = [0u16; 256];
    // SAFETY: `p_cert` is a valid `CERT_CONTEXT`; `name_buf` has capacity 256 UTF-16 code units.
    let chars = unsafe {
        CertGetNameStringW(
            p_cert,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            null(),
            name_buf.as_mut_ptr(),
            name_buf.len() as u32,
        )
    };
    if chars <= 1 {
        return None;
    }
    let name = from_wide_null(&name_buf[..(chars as usize).min(name_buf.len())]);
    if name.is_empty() { None } else { Some(name) }
}

fn map_trust_error(code: i32) -> SignatureStatus {
    let reason = match code {
        TRUST_E_EXPLICIT_DISTRUST => "explicitly distrusted".to_string(),
        TRUST_E_SUBJECT_NOT_TRUSTED => "subject not trusted".to_string(),
        CERT_E_EXPIRED => "certificate expired".to_string(),
        CERT_E_UNTRUSTEDROOT => "untrusted root CA".to_string(),
        CERT_E_REVOKED => "certificate revoked".to_string(),
        CRYPT_E_SECURITY_SETTINGS => "blocked by security policy".to_string(),
        other => format!("0x{:08X}", other as u32),
    };
    SignatureStatus::Untrusted { reason }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_own_process_modules_and_resolves_addresses() {
        let modules = enumerate_process_modules(std::process::id())
            .expect("must enumerate own process modules");
        assert!(
            modules.len() >= 5,
            "expected >=5 modules in test process, got {}",
            modules.len()
        );
        let ntdll = modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case("ntdll.dll"))
            .expect("ntdll.dll must be loaded in every Windows process");
        assert!(ntdll.base_address > 0);
        assert!(ntdll.size_bytes > 0);

        let resolved = resolve_address_to_module(ntdll.base_address + 0x1234, &modules)
            .expect("address inside ntdll must resolve");
        assert_eq!(resolved, format!("{}+0x1234", ntdll.name));
        assert_eq!(
            resolve_address_to_module(ntdll.base_address, &modules),
            Some(ntdll.name.clone())
        );
        assert_eq!(resolve_address_to_module(0, &modules), None);
    }

    #[test]
    fn verifies_signed_windows_system_dll_and_unsigned_temp_file() {
        let ntdll = Path::new(r"C:\Windows\System32\ntdll.dll");
        if ntdll.exists() {
            let status = global_signature_cache().verify_or_cached(ntdll);
            match status {
                SignatureStatus::Verified { signer, .. } => {
                    assert!(
                        signer
                            .as_deref()
                            .unwrap_or_default()
                            .to_ascii_lowercase()
                            .contains("microsoft"),
                        "expected Microsoft signer on ntdll.dll, got {signer:?}"
                    );
                }
                other => panic!("expected ntdll.dll to be Verified, got {other:?}"),
            }
            // Second lookup hits the cache immediately.
            assert!(matches!(
                global_signature_cache().get(ntdll),
                Some(SignatureStatus::Verified { .. })
            ));
        }

        // A freshly created plain file must be detected as Unsigned.
        let tmp =
            std::env::temp_dir().join(format!("rustmgr_unsigned_test_{}.bin", std::process::id()));
        std::fs::write(&tmp, b"not a signed PE binary").expect("write temp file");
        let status = verify_file_signature(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(status, SignatureStatus::Unsigned);
    }

    #[test]
    fn normalizes_nt_module_paths_and_deduplicates_wow64_modules() {
        assert_eq!(
            normalize_module_path(r"\??\C:\Windows\System32\ntdll.dll"),
            PathBuf::from(r"C:\Windows\System32\ntdll.dll")
        );
        assert_eq!(
            normalize_module_path(r"\??\UNC\srv\share\plugin.dll"),
            PathBuf::from(r"\\srv\share\plugin.dll")
        );
        assert_eq!(
            normalize_module_path(r"\\?\unc\srv\share\plugin.dll"),
            PathBuf::from(r"\\srv\share\plugin.dll")
        );
        let sysroot = normalize_module_path(r"\SystemRoot\System32\ntdll.dll");
        assert!(
            sysroot
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(r"\system32\ntdll.dll"),
            "unexpected normalized SystemRoot path: {sysroot:?}"
        );
        // Non-ASCII short/long strings must never panic in `normalize_module_path`.
        assert_eq!(
            normalize_module_path(r"C:\Папка\тест.dll"),
            PathBuf::from(r"C:\Папка\тест.dll")
        );

        let syswow_cmd = Path::new(r"C:\Windows\SysWOW64\cmd.exe");
        if !syswow_cmd.exists() {
            return;
        }
        let mut child = std::process::Command::new(syswow_cmd)
            .args(["/C", "ping -n 15 127.0.0.1 >NUL"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn SysWOW64 cmd.exe");
        let pid = child.id();
        std::thread::sleep(Duration::from_millis(120));

        let mods = enumerate_process_modules(pid);
        let _ = crate::process::kill_process_tree(pid);
        let _ = child.kill();
        let _ = child.wait();
        let mods = mods.expect("enumerate WoW64 modules");
        assert!(!mods.is_empty());
        assert!(
            mods.iter().any(|m| m
                .path
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains("syswow64")),
            "WoW64 modules must include SysWOW64 32-bit images"
        );
        // Base addresses must be strictly increasing (zero duplicate entries!).
        for pair in mods.windows(2) {
            assert!(
                pair[0].base_address < pair[1].base_address,
                "duplicate/unsorted module base_address: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }
    }
}
