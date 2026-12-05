//! Asynchronous background metadata cache for executable paths, version strings, and RGBA icons.
//!
//! Keeps disk I/O (`GetFileVersionInfoW`, `SHGetFileInfoW`, GDI bitmap conversion)
//! completely off the fast `NtQuerySystemInformation` polling thread.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Sender, TrySendError, bounded};
use parking_lot::RwLock;
use rustc_hash::{FxHashMap, FxHashSet};
use tracing::debug;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW,
    ReleaseDC,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGetFileInfoW};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

use crate::process::types::{IconImage, ProcessKey, ProcessMetadata};
use crate::win32::handle::{OwnedGdiObject, OwnedHIcon, OwnedHandle};
use crate::win32::strings::{from_wide_null, from_wide_ptr, to_wide_null};

const MAX_PENDING_REQUESTS: usize = 512;
const MAX_PATH_CACHE_ENTRIES: usize = 512;
const MAX_ICON_POOL_ENTRIES: usize = 256;

#[derive(Default)]
struct CacheState {
    /// Maps `(pid, create_time)` -> resolved metadata (or negative cache entry for inaccessible processes).
    by_process: FxHashMap<ProcessKey, Arc<ProcessMetadata>>,
    /// Maps `(pid, create_time)` -> resolved owner username (e.g. `"zakur"`, `"SYSTEM"`).
    by_process_user: FxHashMap<ProcessKey, Option<String>>,
    /// Deduplicates metadata across processes sharing the same executable path (lowercase key).
    by_exe_path: FxHashMap<String, Arc<ProcessMetadata>>,
    /// Deduplicates identical icon bitmaps by 64-bit FNV-1a content hash so GPUI never uploads duplicates.
    icon_pool: FxHashMap<u64, Arc<IconImage>>,
    /// Tracks keys currently queued or in-flight to prevent duplicate work.
    in_flight: FxHashSet<ProcessKey>,
}

/// Asynchronous cache resolving process executable paths, version strings, and shell icons.
pub struct ProcessMetadataCache {
    state: Arc<RwLock<CacheState>>,
    shutdown: Arc<AtomicBool>,
    tx: Option<Sender<ProcessKey>>,
    worker: Option<JoinHandle<()>>,
}

impl ProcessMetadataCache {
    /// Spawns the background metadata worker thread.
    #[must_use]
    pub fn new() -> Self {
        let state = Arc::new(RwLock::new(CacheState::default()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx) = bounded::<ProcessKey>(MAX_PENDING_REQUESTS);

        let state_worker = Arc::clone(&state);
        let shutdown_worker = Arc::clone(&shutdown);
        let worker = thread::Builder::new()
            .name("rustmgr-metadata".to_string())
            .spawn(move || {
                // Initialize STA COM on this worker thread for `SHGetFileInfoW`.
                // SAFETY: Paired with `CoUninitialize` before thread exit if succeeded.
                let com_hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
                let com_ok = com_hr >= 0;

                while !shutdown_worker.load(Ordering::Acquire) {
                    let Ok(key) = rx.recv() else {
                        break;
                    };
                    if shutdown_worker.load(Ordering::Acquire) {
                        break;
                    }
                    resolve_and_store(&state_worker, key);
                }

                if com_ok {
                    // SAFETY: Matches successful `CoInitializeEx` on this same thread.
                    unsafe {
                        CoUninitialize();
                    }
                }
            })
            .ok();

        Self {
            state,
            shutdown,
            tx: Some(tx),
            worker,
        }
    }

    /// Non-blocking cache lookup. If absent, schedules asynchronous resolution on the worker thread.
    #[must_use]
    pub fn get_or_enqueue(&self, key: ProcessKey) -> Option<Arc<ProcessMetadata>> {
        self.get_or_enqueue_with_user(key).0
    }

    /// Non-blocking cache lookup returning both executable metadata and resolved account username.
    #[must_use]
    pub fn get_or_enqueue_with_user(
        &self,
        key: ProcessKey,
    ) -> (Option<Arc<ProcessMetadata>>, Option<String>) {
        if key.pid == 0 || key.pid == 4 {
            return (None, Some("SYSTEM".to_string()));
        }
        {
            let guard = self.state.read();
            if let Some(meta) = guard.by_process.get(&key) {
                let user = guard.by_process_user.get(&key).cloned().flatten();
                return (Some(Arc::clone(meta)), user);
            }
            if guard.in_flight.contains(&key) {
                return (None, None);
            }
        }

        let Some(tx) = self.tx.as_ref() else {
            return (None, None);
        };
        let mut guard = self.state.write();
        if let Some(meta) = guard.by_process.get(&key) {
            let user = guard.by_process_user.get(&key).cloned().flatten();
            return (Some(Arc::clone(meta)), user);
        }
        if guard.in_flight.insert(key) {
            match tx.try_send(key) {
                Ok(()) => {}
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                    guard.in_flight.remove(&key);
                }
            }
        }
        (None, None)
    }

    /// Synchronously resolves metadata for a single PID (useful for on-demand inspector or tests).
    #[must_use]
    pub fn resolve_now(&self, key: ProcessKey) -> Arc<ProcessMetadata> {
        resolve_and_store(&self.state, key)
    }

    /// Evicts entries belonging to exited processes so memory usage stays bounded without
    /// discarding active executable metadata or causing duplicate GPU icon uploads.
    pub fn retain_active_keys(&self, active: &FxHashSet<ProcessKey>) {
        let mut guard = self.state.write();
        guard.by_process.retain(|k, _| active.contains(k));
        guard.by_process_user.retain(|k, _| active.contains(k));
        guard.in_flight.retain(|k| active.contains(k));
        if guard.by_exe_path.len() > MAX_PATH_CACHE_ENTRIES {
            // Only evict unreferenced exe paths so live processes keep stable Arc pointers.
            guard
                .by_exe_path
                .retain(|_, arc| Arc::strong_count(arc) > 1);
        }
        if guard.icon_pool.len() > MAX_ICON_POOL_ENTRIES {
            guard.icon_pool.retain(|_, arc| Arc::strong_count(arc) > 1);
        }
    }
}

impl Default for ProcessMetadataCache {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ProcessMetadataCache {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // Drop sender BEFORE joining so a sleeping `rx.recv()` wakes immediately.
        drop(self.tx.take());
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn resolve_and_store(state: &RwLock<CacheState>, key: ProcessKey) -> Arc<ProcessMetadata> {
    let exe_path = query_process_exe_path(key.pid);
    let username = query_process_username(key.pid);

    if let Some(path) = &exe_path {
        let path_key = path.to_string_lossy().to_ascii_lowercase();
        // Fast reuse across identical executables (e.g. multiple browser renderers).
        // IMPORTANT: Drop the read guard at the semicolon BEFORE acquiring `state.write()`.
        let existing = state.read().by_exe_path.get(&path_key).cloned();
        if let Some(existing) = existing {
            let mut guard = state.write();
            guard.by_process.insert(key, Arc::clone(&existing));
            guard.by_process_user.insert(key, username);
            guard.in_flight.remove(&key);
            return existing;
        }

        let mut meta = query_version_info(path);
        meta.exe_path = Some(path.clone());
        let raw_icon = extract_small_icon_rgba(path);

        let mut guard = state.write();
        if let Some(icon) = raw_icon {
            let hash = icon.content_hash();
            let shared = guard
                .icon_pool
                .entry(hash)
                .or_insert_with(|| Arc::new(icon))
                .clone();
            meta.icon = Some(shared);
        }
        let arc = Arc::new(meta);
        guard.by_exe_path.insert(path_key, Arc::clone(&arc));
        guard.by_process.insert(key, Arc::clone(&arc));
        guard.by_process_user.insert(key, username);
        guard.in_flight.remove(&key);
        return arc;
    }

    // Negative cache entry so we don't repeatedly fail on PPL/kernel processes every tick.
    let empty = Arc::new(ProcessMetadata::default());
    let mut guard = state.write();
    guard.by_process.insert(key, Arc::clone(&empty));
    guard.by_process_user.insert(key, username);
    guard.in_flight.remove(&key);
    empty
}

/// Queries the Windows account username (e.g. `"zakur"` or `"SYSTEM"`) owning `pid`.
#[must_use]
pub fn query_process_username(pid: u32) -> Option<String> {
    if pid == 0 || pid == 4 {
        return Some("SYSTEM".to_string());
    }
    // SAFETY: Limited read-only process handle.
    let raw_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let proc_handle = OwnedHandle::new(raw_proc)?;

    let mut raw_token = null_mut();
    // SAFETY: Valid owned process handle; `raw_token` is output storage.
    if unsafe { OpenProcessToken(proc_handle.raw(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return None;
    }
    let token = OwnedHandle::new(raw_token)?;

    let mut needed = 0u32;
    // SAFETY: First call queries required buffer size for `TokenUser`.
    unsafe {
        GetTokenInformation(token.raw(), TokenUser, null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed > 64 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` has exact byte capacity `needed`.
    if unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            buf.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return None;
    }
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return None;
    }
    // SAFETY: `buf` begins with a valid `TOKEN_USER` structure populated by Windows.
    let token_user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
    let sid = token_user.User.Sid;
    if sid.is_null() {
        return None;
    }

    let mut name_buf = [0u16; 128];
    let mut name_len = name_buf.len() as u32;
    let mut domain_buf = [0u16; 128];
    let mut domain_len = domain_buf.len() as u32;
    let mut sid_use: SID_NAME_USE = 0;
    // SAFETY: `sid` points into `buf`; output buffers have exact lengths `name_len` and `domain_len`.
    let ok = unsafe {
        LookupAccountSidW(
            null(),
            sid,
            name_buf.as_mut_ptr(),
            &mut name_len,
            domain_buf.as_mut_ptr(),
            &mut domain_len,
            &mut sid_use,
        )
    };
    if ok == 0 || name_len == 0 {
        return None;
    }
    let account = from_wide_null(&name_buf[..(name_len as usize).min(name_buf.len())]);
    if account.is_empty() {
        None
    } else {
        Some(account)
    }
}

/// Queries the full Win32 executable path of `pid` using `PROCESS_QUERY_LIMITED_INFORMATION`.
#[must_use]
pub fn query_process_exe_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 || pid == 4 {
        return None;
    }
    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` is read-only.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let handle = OwnedHandle::new(raw)?;

    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is valid writable UTF-16 memory of `len` elements.
    let ok = unsafe { QueryFullProcessImageNameW(handle.raw(), 0, buf.as_mut_ptr(), &mut len) };
    if ok == 0 || len == 0 {
        return None;
    }
    let path_str = String::from_utf16_lossy(&buf[..len as usize]);
    Some(PathBuf::from(path_str))
}

/// Reads standard PE version strings (`FileDescription`, `CompanyName`, `ProductName`, `FileVersion`).
#[must_use]
pub fn query_version_info(path: &Path) -> ProcessMetadata {
    let mut meta = ProcessMetadata::default();
    let wide_path = to_wide_null(path);

    let mut dummy = 0u32;
    // SAFETY: `wide_path` is NUL-terminated UTF-16.
    let size = unsafe { GetFileVersionInfoSizeW(wide_path.as_ptr(), &mut dummy) };
    if size == 0 {
        return meta;
    }

    let mut data = vec![0u8; size as usize];
    // SAFETY: `data` has exact byte capacity `size`.
    let ok = unsafe {
        GetFileVersionInfoW(
            wide_path.as_ptr(),
            0,
            size,
            data.as_mut_ptr().cast::<c_void>(),
        )
    };
    if ok == 0 {
        return meta;
    }

    // Discover preferred (language, codepage) pairs from `\VarFileInfo\Translation`.
    let mut lang_codepages: Vec<(u16, u16)> = Vec::new();
    let trans_query = to_wide_null(r"\VarFileInfo\Translation");
    let mut trans_ptr: *mut c_void = null_mut();
    let mut trans_len = 0u32;
    // SAFETY: `data` holds the version resource block returned by `GetFileVersionInfoW`.
    if unsafe {
        VerQueryValueW(
            data.as_ptr().cast::<c_void>(),
            trans_query.as_ptr(),
            &mut trans_ptr,
            &mut trans_len,
        )
    } != 0
        && !trans_ptr.is_null()
        && trans_len >= 4
    {
        let pairs = (trans_len as usize) / 4;
        // SAFETY: `trans_ptr` points into `data` with at least `pairs * 2` u16 values.
        let slice = unsafe { std::slice::from_raw_parts(trans_ptr.cast::<u16>(), pairs * 2) };
        for &[lang, cp] in slice.as_chunks::<2>().0 {
            lang_codepages.push((lang, cp));
        }
    }
    // Common fallbacks (US English Unicode, Multilingual, neutral).
    lang_codepages.push((0x0409, 0x04B0));
    lang_codepages.push((0x0409, 0x04E4));
    lang_codepages.push((0x0409, 0x0000));

    let read_field = |field: &str| -> Option<String> {
        for &(lang, cp) in &lang_codepages {
            let sub_block = to_wide_null(format!(r"\StringFileInfo\{lang:04X}{cp:04X}\{field}"));
            let mut val_ptr: *mut c_void = null_mut();
            let mut val_len = 0u32;
            // SAFETY: `data` is a valid version info block; `sub_block` is NUL-terminated.
            let found = unsafe {
                VerQueryValueW(
                    data.as_ptr().cast::<c_void>(),
                    sub_block.as_ptr(),
                    &mut val_ptr,
                    &mut val_len,
                )
            };
            if found != 0 && !val_ptr.is_null() && val_len > 0 {
                // SAFETY: `val_ptr` points to a NUL-terminated UTF-16 string inside `data`.
                let s = unsafe { from_wide_ptr(val_ptr.cast::<u16>()) };
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    };

    meta.file_description = read_field("FileDescription");
    meta.company_name = read_field("CompanyName");
    meta.product_name = read_field("ProductName");
    meta.file_version = read_field("FileVersion");
    meta
}

/// Extracts the small shell icon for `path` and converts it into straight RGBA8 pixels.
#[must_use]
pub fn extract_small_icon_rgba(path: &Path) -> Option<IconImage> {
    // Microsoft requires COM initialization on the calling thread prior to `SHGetFileInfoW`.
    // Guard with RAII so standalone callers (and multi-threaded tests) never hit `CO_E_NOTINITIALIZED`
    // races while threads already initialized as STA/MTA remain balanced.
    struct StaComGuard(bool);
    impl Drop for StaComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Matches successful `CoInitializeEx` (`S_OK` or `S_FALSE`) on this thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }
    // SAFETY: Standard per-thread STA COM initialization; balanced by `StaComGuard`.
    let com_hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    let _com_guard = StaComGuard(com_hr >= 0);

    // Serialize `SHGetFileInfoW` calls across threads: Windows' `shell32.dll` lazy-initializes
    // its process-global shell image list and can return `res != 0` with `hIcon == NULL` under
    // concurrent multi-threaded calls.
    static SHELL_ICON_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _shell_guard = SHELL_ICON_LOCK.lock();

    let wide_path = to_wide_null(path);
    let mut sfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    // SAFETY: `wide_path` is NUL-terminated UTF-16; `sfi` has exact size.
    let res = unsafe {
        SHGetFileInfoW(
            wide_path.as_ptr(),
            0,
            &mut sfi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SMALLICON,
        )
    };
    if res == 0 {
        return None;
    }
    let icon = OwnedHIcon::new(sfi.hIcon)?;
    drop(_shell_guard);
    hicon_to_rgba(icon.raw())
}

fn hicon_to_rgba(hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON) -> Option<IconImage> {
    let mut info = ICONINFO {
        fIcon: 0,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: null_mut(),
        hbmColor: null_mut(),
    };
    // SAFETY: `hicon` is a valid `HICON`; `info` is valid output storage.
    if unsafe { GetIconInfo(hicon, &mut info) } == 0 {
        return None;
    }
    let color_bmp = OwnedGdiObject::new(info.hbmColor);
    let mask_bmp = OwnedGdiObject::new(info.hbmMask);

    let target_bmp = color_bmp.as_ref()?;
    let mut bmp: BITMAP = unsafe { std::mem::zeroed() };
    // SAFETY: `target_bmp` is a valid `HBITMAP`.
    if unsafe {
        GetObjectW(
            target_bmp.raw(),
            size_of::<BITMAP>() as i32,
            (&mut bmp as *mut BITMAP).cast::<c_void>(),
        )
    } == 0
    {
        return None;
    }

    let width = u32::try_from(bmp.bmWidth).ok()?;
    let height = u32::try_from(bmp.bmHeight).ok()?;
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return None;
    }

    // SAFETY: `GetDC(null)` returns the screen DC; released below.
    let hdc = unsafe { GetDC(null_mut()) };
    if hdc.is_null() {
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // Top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [unsafe { std::mem::zeroed() }],
    };

    let pixel_count = (width as usize) * (height as usize);
    let mut bgra = vec![0u8; pixel_count * 4];
    // SAFETY: `bgra` has exact size for top-down 32bpp `width x height` bitmap.
    let lines = unsafe {
        GetDIBits(
            hdc,
            target_bmp.raw(),
            0,
            height,
            bgra.as_mut_ptr().cast::<c_void>(),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };

    // Check if the icon actually carries an alpha channel; legacy icons store transparency in `hbmMask`.
    let has_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if lines > 0 && !has_alpha {
        if let Some(mask) = mask_bmp.as_ref() {
            let mut mask_bgra = vec![0u8; pixel_count * 4];
            // SAFETY: Reads mask bitmap with identical dimensions.
            let mask_lines = unsafe {
                GetDIBits(
                    hdc,
                    mask.raw(),
                    0,
                    height,
                    mask_bgra.as_mut_ptr().cast::<c_void>(),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            };
            if mask_lines > 0 {
                for (px, m) in bgra
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(mask_bgra.as_chunks::<4>().0)
                {
                    // White mask pixel => transparent; black mask pixel => opaque.
                    px[3] = if m[0] == 0 { 255 } else { 0 };
                }
            } else {
                for px in bgra.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        } else {
            for px in bgra.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        }
    }

    // SAFETY: Releases screen DC acquired above.
    unsafe {
        ReleaseDC(null_mut(), hdc);
    }

    if lines == 0 {
        debug!("GetDIBits returned 0 scanlines for icon");
        return None;
    }

    // Convert BGRA -> RGBA.
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }

    let _ = from_wide_null; // keep import clean if needed
    Some(IconImage {
        width,
        height,
        rgba: bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_current_process_exe_path_and_system_exe_metadata() {
        let own_pid = std::process::id();
        let path = query_process_exe_path(own_pid).expect("own exe path must be queryable");
        assert!(path.exists());

        let notepad = PathBuf::from(r"C:\Windows\System32\cmd.exe");
        if notepad.exists() {
            let meta = query_version_info(&notepad);
            assert!(
                meta.company_name
                    .as_deref()
                    .unwrap_or_default()
                    .contains("Microsoft"),
                "expected Microsoft company name on cmd.exe, got {:?}",
                meta.company_name
            );
            let icon = extract_small_icon_rgba(&notepad);
            assert!(
                icon.is_some(),
                "cmd.exe should yield a valid RGBA shell icon"
            );
            let img = icon.unwrap();
            assert!(img.width > 0 && img.height > 0);
            assert_eq!(img.rgba.len(), (img.width * img.height * 4) as usize);
        }
    }

    #[test]
    fn cache_resolve_now_and_deduplicate() {
        let cache = ProcessMetadataCache::new();
        let key = ProcessKey {
            pid: std::process::id(),
            create_time_100ns: 1,
        };
        let m1 = cache.resolve_now(key);
        assert!(m1.exe_path.is_some());
        let m2 = cache
            .get_or_enqueue(key)
            .expect("second lookup must hit cache");
        assert!(Arc::ptr_eq(&m1, &m2));
    }
}
