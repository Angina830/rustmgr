//! Asynchronous background metadata cache for executable paths, version strings, and
//! lazy on-demand RGBA shell icons.
//!
//! Keeps disk I/O (`GetFileVersionInfoW`, `SHGetFileInfoW`, GDI bitmap conversion)
//! completely off the fast `NtQuerySystemInformation` polling thread, and avoids
//! eagerly extracting shell icons for hundreds of unseen background processes.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Sender, TrySendError, bounded, select};
use parking_lot::RwLock;
use rustc_hash::{FxHashMap, FxHashSet};
use tracing::debug;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW,
    ReleaseDC,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
    TokenElevation, TokenUser,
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
const MAX_PENDING_ICON_REQUESTS: usize = 256;
const MAX_PATH_CACHE_ENTRIES: usize = 512;
const MAX_FAILED_ICON_PATHS: usize = 512;

/// Maximum number of distinct executable paths retaining extracted RGBA icons simultaneously.
pub const MAX_CACHED_ICONS: usize = 192;

/// Optional callback invoked when newly requested icons finish extracting on the background worker.
pub type IconReadyCallback = Arc<dyn Fn() + Send + Sync>;

struct CachedIconEntry {
    icon: Arc<IconImage>,
    last_used: AtomicU64,
}

/// Bounded LRU icon store with FNV-1a content-hash deduplication and negative caching.
///
/// Lookups take only a shared read lock (bumping `last_used` via an atomic counter),
/// keeping hot UI render paths contention-free while enforcing a strict memory cap.
struct BoundedIconStore {
    by_path: FxHashMap<String, CachedIconEntry>,
    icon_pool: FxHashMap<u64, Arc<IconImage>>,
    failed_paths: FxHashSet<String>,
    in_flight: FxHashSet<String>,
    lru_clock: AtomicU64,
    max_icons: usize,
}

impl BoundedIconStore {
    fn new(max_icons: usize) -> Self {
        Self {
            by_path: FxHashMap::default(),
            icon_pool: FxHashMap::default(),
            failed_paths: FxHashSet::default(),
            in_flight: FxHashSet::default(),
            lru_clock: AtomicU64::new(0),
            max_icons: max_icons.max(1),
        }
    }

    fn get_touch(&self, path_key: &str) -> Option<Arc<IconImage>> {
        let entry = self.by_path.get(path_key)?;
        let tick = self
            .lru_clock
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        entry.last_used.store(tick, Ordering::Relaxed);
        Some(Arc::clone(&entry.icon))
    }

    fn should_skip_enqueue(&self, path_key: &str) -> bool {
        self.by_path.contains_key(path_key)
            || self.failed_paths.contains(path_key)
            || self.in_flight.contains(path_key)
    }

    fn insert_extracted(
        &mut self,
        path_key: String,
        icon: Option<IconImage>,
    ) -> (Option<Arc<IconImage>>, Vec<String>) {
        self.in_flight.remove(&path_key);
        let Some(icon) = icon else {
            if self.failed_paths.len() >= MAX_FAILED_ICON_PATHS {
                self.failed_paths.clear();
            }
            self.failed_paths.insert(path_key);
            return (None, Vec::new());
        };

        self.failed_paths.remove(&path_key);
        let hash = icon.content_hash();
        let shared = self
            .icon_pool
            .entry(hash)
            .or_insert_with(|| Arc::new(icon))
            .clone();
        let tick = self
            .lru_clock
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        self.by_path.insert(
            path_key,
            CachedIconEntry {
                icon: Arc::clone(&shared),
                last_used: AtomicU64::new(tick),
            },
        );
        let evicted = self.evict_if_needed();
        (Some(shared), evicted)
    }

    fn evict_if_needed(&mut self) -> Vec<String> {
        let mut evicted = Vec::new();
        while self.by_path.len() > self.max_icons {
            let oldest_key = self
                .by_path
                .iter()
                .min_by_key(|(_, entry)| entry.last_used.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone());
            let Some(key) = oldest_key else {
                break;
            };
            self.by_path.remove(&key);
            evicted.push(key);
        }
        if !evicted.is_empty() || self.icon_pool.len() > self.max_icons {
            self.icon_pool.retain(|_, arc| Arc::strong_count(arc) > 1);
        }
        evicted
    }

    fn len(&self) -> usize {
        self.by_path.len()
    }
}

struct CacheState {
    /// Maps `(pid, create_time)` -> resolved metadata (or negative cache entry for inaccessible processes).
    by_process: FxHashMap<ProcessKey, Arc<ProcessMetadata>>,
    /// Maps `(pid, create_time)` -> resolved owner username (e.g. `"zakur"`, `"SYSTEM"`).
    by_process_user: FxHashMap<ProcessKey, Option<String>>,
    /// Maps `(pid, create_time)` -> resolved token elevation (`Some(true)` = elevated).
    by_process_elevated: FxHashMap<ProcessKey, Option<bool>>,
    /// Deduplicates metadata across processes sharing the same executable path (lowercase key).
    by_exe_path: FxHashMap<String, Arc<ProcessMetadata>>,
    /// Bounded LRU cache of extracted shell icons keyed by lowercase executable path.
    icons: BoundedIconStore,
    /// Tracks process keys currently queued or in-flight to prevent duplicate work.
    in_flight: FxHashSet<ProcessKey>,
}

impl CacheState {
    fn new(max_icons: usize) -> Self {
        Self {
            by_process: FxHashMap::default(),
            by_process_user: FxHashMap::default(),
            by_process_elevated: FxHashMap::default(),
            by_exe_path: FxHashMap::default(),
            icons: BoundedIconStore::new(max_icons),
            in_flight: FxHashSet::default(),
        }
    }
}

/// Asynchronous cache resolving process executable paths, version strings, and
/// (lazily by default) bounded RGBA shell icons.
pub struct ProcessMetadataCache {
    state: Arc<RwLock<CacheState>>,
    shutdown: Arc<AtomicBool>,
    meta_tx: Option<Sender<ProcessKey>>,
    icon_tx: Option<Sender<PathBuf>>,
    worker: Option<JoinHandle<()>>,
    lazy_icons: bool,
}

impl ProcessMetadataCache {
    /// Spawns the background metadata worker thread with **lazy icon extraction** enabled
    /// (zero shell icon extraction until an executable path is requested on demand) and
    /// bounded to [`MAX_CACHED_ICONS`] entries.
    #[must_use]
    pub fn new() -> Self {
        Self::with_options(true, MAX_CACHED_ICONS)
    }

    /// Explicit alias for [`Self::new`] (lazy on-demand icon extraction bounded to [`MAX_CACHED_ICONS`]).
    #[must_use]
    pub fn new_lazy() -> Self {
        Self::with_options(true, MAX_CACHED_ICONS)
    }

    /// Spawns the background metadata worker thread with eager icon extraction (extracts
    /// shell icons as processes are discovered, still bounded to [`MAX_CACHED_ICONS`]).
    #[must_use]
    pub fn new_eager() -> Self {
        Self::with_options(false, MAX_CACHED_ICONS)
    }

    /// Spawns a metadata cache with explicit icon laziness and LRU capacity settings.
    #[must_use]
    pub fn with_options(lazy_icons: bool, max_icons: usize) -> Self {
        let state = Arc::new(RwLock::new(CacheState::new(max_icons)));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (meta_tx, meta_rx) = bounded::<ProcessKey>(MAX_PENDING_REQUESTS);
        let (icon_tx, icon_rx) = bounded::<PathBuf>(MAX_PENDING_ICON_REQUESTS);

        let state_worker = Arc::clone(&state);
        let shutdown_worker = Arc::clone(&shutdown);
        let worker = thread::Builder::new()
            .name("rustmgr-metadata".to_string())
            .spawn(move || {
                // Only initialize STA COM when this worker extracts shell icons eagerly;
                // lazy icon extraction runs on `GlobalLazyIconCache`'s dedicated STA thread.
                let com_ok = if !lazy_icons {
                    // SAFETY: Paired with `CoUninitialize` before thread exit if succeeded.
                    unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0 }
                } else {
                    false
                };

                while !shutdown_worker.load(Ordering::Acquire) {
                    // Always prioritize on-demand visible icon requests ahead of bulk metadata.
                    if let Ok(path) = icon_rx.try_recv() {
                        resolve_icon_and_store(&state_worker, &path);
                        continue;
                    }

                    select! {
                        recv(icon_rx) -> msg => {
                            match msg {
                                Ok(path) => {
                                    if !shutdown_worker.load(Ordering::Acquire) {
                                        resolve_icon_and_store(&state_worker, &path);
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        recv(meta_rx) -> msg => {
                            match msg {
                                Ok(key) => {
                                    if !shutdown_worker.load(Ordering::Acquire) {
                                        resolve_and_store(&state_worker, key, lazy_icons);
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    }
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
            meta_tx: Some(meta_tx),
            icon_tx: Some(icon_tx),
            worker,
            lazy_icons,
        }
    }

    /// Returns `true` if this cache extracts icons lazily on demand rather than eagerly.
    #[must_use]
    pub const fn is_lazy_icons(&self) -> bool {
        self.lazy_icons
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
        let (meta, user, _) = self.get_or_enqueue_with_identity(key);
        (meta, user)
    }

    /// Non-blocking cache lookup returning executable metadata, resolved account username,
    /// and token elevation flag (`Some(true)` = elevated).
    #[must_use]
    pub fn get_or_enqueue_with_identity(
        &self,
        key: ProcessKey,
    ) -> (Option<Arc<ProcessMetadata>>, Option<String>, Option<bool>) {
        if key.pid == 0 || key.pid == 4 {
            return (None, Some("SYSTEM".to_string()), Some(true));
        }
        {
            let guard = self.state.read();
            if let Some(meta) = guard.by_process.get(&key) {
                let user = guard.by_process_user.get(&key).cloned().flatten();
                let elevated = guard.by_process_elevated.get(&key).copied().flatten();
                return (Some(Arc::clone(meta)), user, elevated);
            }
            if guard.in_flight.contains(&key) {
                return (None, None, None);
            }
        }

        let Some(tx) = self.meta_tx.as_ref() else {
            return (None, None, None);
        };
        let mut guard = self.state.write();
        if let Some(meta) = guard.by_process.get(&key) {
            let user = guard.by_process_user.get(&key).cloned().flatten();
            let elevated = guard.by_process_elevated.get(&key).copied().flatten();
            return (Some(Arc::clone(meta)), user, elevated);
        }
        if guard.in_flight.insert(key) {
            match tx.try_send(key) {
                Ok(()) => {}
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                    guard.in_flight.remove(&key);
                }
            }
        }
        (None, None, None)
    }

    /// Enqueues lazy asynchronous shell-icon extraction for `exe_path` if not already
    /// cached, negative-cached, or in-flight. Never blocks the caller.
    pub fn request_icon(&self, exe_path: impl AsRef<Path>) {
        let path = exe_path.as_ref();
        if path.as_os_str().is_empty() {
            return;
        }
        let path_key = normalize_exe_path_key(path);
        {
            let guard = self.state.read();
            if guard.icons.get_touch(&path_key).is_some()
                || guard.icons.should_skip_enqueue(&path_key)
            {
                return;
            }
        }

        let Some(tx) = self.icon_tx.as_ref() else {
            return;
        };
        let mut guard = self.state.write();
        if guard.icons.should_skip_enqueue(&path_key) {
            return;
        }
        if guard.icons.in_flight.insert(path_key.clone()) {
            match tx.try_send(path.to_path_buf()) {
                Ok(()) => {}
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                    guard.icons.in_flight.remove(&path_key);
                }
            }
        }
    }

    /// Batch helper enqueueing lazy icon extraction for multiple visible executable paths.
    pub fn request_icons<I, P>(&self, exe_paths: I)
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        for path in exe_paths {
            self.request_icon(path);
        }
    }

    /// Non-blocking O(1) lookup of an already-extracted icon for `exe_path` (updates LRU recency).
    #[must_use]
    pub fn get_cached_icon(&self, exe_path: impl AsRef<Path>) -> Option<Arc<IconImage>> {
        let path = exe_path.as_ref();
        if path.as_os_str().is_empty() {
            return None;
        }
        let path_key = normalize_exe_path_key(path);
        self.state.read().icons.get_touch(&path_key)
    }

    /// Fast combined path: returns the cached icon immediately if present, or schedules
    /// asynchronous lazy extraction and returns `None` for the current frame.
    #[must_use]
    pub fn get_or_request_icon(&self, exe_path: impl AsRef<Path>) -> Option<Arc<IconImage>> {
        let path = exe_path.as_ref();
        if let Some(icon) = self.get_cached_icon(path) {
            return Some(icon);
        }
        self.request_icon(path);
        None
    }

    /// Synchronously extracts and caches the small shell icon for `exe_path` (updating any
    /// cached [`ProcessMetadata`] entries referencing that path).
    #[must_use]
    pub fn resolve_icon_now(&self, exe_path: impl AsRef<Path>) -> Option<Arc<IconImage>> {
        resolve_icon_and_store(&self.state, exe_path.as_ref())
    }

    /// Returns the number of executable paths currently holding cached icons.
    #[must_use]
    pub fn cached_icon_count(&self) -> usize {
        self.state.read().icons.len()
    }

    /// Enforces the bounded LRU icon capacity and trims unreferenced deduplicated bitmaps.
    pub fn evict_icons_if_needed(&self) {
        let mut guard = self.state.write();
        let evicted = guard.icons.evict_if_needed();
        for evicted_key in evicted {
            update_metadata_icon_for_path(&mut guard, &evicted_key, None);
        }
        guard
            .icons
            .icon_pool
            .retain(|_, arc| Arc::strong_count(arc) > 1);
    }

    /// Synchronously resolves metadata for a single PID (useful for on-demand inspector or tests).
    #[must_use]
    pub fn resolve_now(&self, key: ProcessKey) -> Arc<ProcessMetadata> {
        resolve_and_store(&self.state, key, self.lazy_icons)
    }

    /// Evicts entries belonging to exited processes so memory usage stays bounded without
    /// discarding active executable metadata or causing duplicate GPU icon uploads.
    pub fn retain_active_keys(&self, active: &FxHashSet<ProcessKey>) {
        let mut guard = self.state.write();
        guard.by_process.retain(|k, _| active.contains(k));
        guard.by_process_user.retain(|k, _| active.contains(k));
        guard.by_process_elevated.retain(|k, _| active.contains(k));
        guard.in_flight.retain(|k| active.contains(k));
        if guard.by_exe_path.len() > MAX_PATH_CACHE_ENTRIES {
            // Only evict unreferenced exe paths so live processes keep stable Arc pointers.
            guard
                .by_exe_path
                .retain(|_, arc| Arc::strong_count(arc) > 1);
        }
        let evicted = guard.icons.evict_if_needed();
        for evicted_key in evicted {
            update_metadata_icon_for_path(&mut guard, &evicted_key, None);
        }
        guard
            .icons
            .icon_pool
            .retain(|_, arc| Arc::strong_count(arc) > 1);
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
        // Drop senders BEFORE joining so a sleeping `select!` wakes immediately.
        drop(self.meta_tx.take());
        drop(self.icon_tx.take());
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Process-wide lazy icon service for UI frontends (`uniform_list` visible rows)
// ---------------------------------------------------------------------------

static ICON_READY_CALLBACK: RwLock<Option<IconReadyCallback>> = RwLock::new(None);

struct GlobalLazyIconCache {
    store: Arc<RwLock<BoundedIconStore>>,
    tx: Sender<PathBuf>,
}

impl GlobalLazyIconCache {
    fn init() -> Self {
        let store = Arc::new(RwLock::new(BoundedIconStore::new(MAX_CACHED_ICONS)));
        let (tx, rx) = bounded::<PathBuf>(MAX_PENDING_ICON_REQUESTS);

        let store_worker = Arc::clone(&store);
        let _ = thread::Builder::new()
            .name("rustmgr-lazy-icons".to_string())
            .spawn(move || {
                // SAFETY: Paired with `CoUninitialize` before thread exit if succeeded.
                let com_hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
                let com_ok = com_hr >= 0;

                let mut newly_ready = 0usize;
                while let Ok(path) = rx.recv() {
                    let path_key = normalize_exe_path_key(&path);
                    let extracted = extract_small_icon_rgba(&path);
                    let got_icon = extracted.is_some();
                    {
                        let mut guard = store_worker.write();
                        let _ = guard.insert_extracted(path_key, extracted);
                    }
                    if got_icon {
                        newly_ready += 1;
                    }
                    // Batch wake notifications so scrolling 20 visible rows triggers 1-3 repaints.
                    if newly_ready > 0 && (rx.is_empty() || newly_ready >= 8) {
                        newly_ready = 0;
                        if let Some(cb) = ICON_READY_CALLBACK.read().clone() {
                            cb();
                        }
                    }
                }

                if com_ok {
                    // SAFETY: Matches successful `CoInitializeEx` on this same thread.
                    unsafe {
                        CoUninitialize();
                    }
                }
            });

        Self { store, tx }
    }

    fn request(&self, path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        let path_key = normalize_exe_path_key(path);
        {
            let guard = self.store.read();
            if guard.get_touch(&path_key).is_some() || guard.should_skip_enqueue(&path_key) {
                return;
            }
        }
        let mut guard = self.store.write();
        if guard.should_skip_enqueue(&path_key) {
            return;
        }
        if guard.in_flight.insert(path_key.clone()) {
            match self.tx.try_send(path.to_path_buf()) {
                Ok(()) => {}
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                    guard.in_flight.remove(&path_key);
                }
            }
        }
    }

    fn get_cached(&self, path: &Path) -> Option<Arc<IconImage>> {
        if path.as_os_str().is_empty() {
            return None;
        }
        let path_key = normalize_exe_path_key(path);
        self.store.read().get_touch(&path_key)
    }
}

fn global_lazy_icon_cache() -> &'static GlobalLazyIconCache {
    static GLOBAL: OnceLock<GlobalLazyIconCache> = OnceLock::new();
    GLOBAL.get_or_init(GlobalLazyIconCache::init)
}

/// Registers an optional repaint/wake callback invoked on the background icon thread whenever
/// a batch of lazily requested executable icons finishes extracting.
pub fn set_icon_ready_callback(callback: Option<IconReadyCallback>) {
    *ICON_READY_CALLBACK.write() = callback;
}

/// Enqueues asynchronous lazy icon extraction for a single visible executable path
/// using the process-wide bounded LRU icon cache ([`MAX_CACHED_ICONS`]).
pub fn request_icon_for_path(exe_path: impl AsRef<Path>) {
    global_lazy_icon_cache().request(exe_path.as_ref());
}

/// Enqueues asynchronous lazy icon extraction for a batch of visible executable paths.
pub fn request_icons_for_paths<I, P>(exe_paths: I)
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    let cache = global_lazy_icon_cache();
    for path in exe_paths {
        cache.request(path.as_ref());
    }
}

/// Non-blocking O(1) lookup of a lazily extracted icon for `exe_path`.
#[must_use]
pub fn get_cached_icon_for_path(exe_path: impl AsRef<Path>) -> Option<Arc<IconImage>> {
    global_lazy_icon_cache().get_cached(exe_path.as_ref())
}

/// Convenience helper for virtualized UI rows: returns the cached icon immediately if present,
/// otherwise schedules background extraction for `exe_path` and returns `None` for this frame.
#[must_use]
pub fn get_or_request_icon_for_path(exe_path: impl AsRef<Path>) -> Option<Arc<IconImage>> {
    let path = exe_path.as_ref();
    let cache = global_lazy_icon_cache();
    if let Some(icon) = cache.get_cached(path) {
        return Some(icon);
    }
    cache.request(path);
    None
}

/// Returns the number of executable paths currently cached in the process-wide lazy icon cache.
#[must_use]
pub fn cached_global_icon_count() -> usize {
    global_lazy_icon_cache().store.read().len()
}

fn normalize_exe_path_key(path: &Path) -> String {
    path.to_string_lossy().to_ascii_lowercase()
}

fn update_metadata_icon_for_path(
    guard: &mut CacheState,
    path_key: &str,
    new_icon: Option<Arc<IconImage>>,
) {
    let Some(old_arc) = guard.by_exe_path.get(path_key).cloned() else {
        return;
    };
    let unchanged = match (&old_arc.icon, &new_icon) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return;
    }

    let mut updated = (*old_arc).clone();
    updated.icon = new_icon;
    let new_arc = Arc::new(updated);
    guard
        .by_exe_path
        .insert(path_key.to_string(), Arc::clone(&new_arc));
    for proc_meta in guard.by_process.values_mut() {
        if Arc::ptr_eq(proc_meta, &old_arc) {
            *proc_meta = Arc::clone(&new_arc);
        }
    }
}

fn resolve_icon_and_store(state: &RwLock<CacheState>, path: &Path) -> Option<Arc<IconImage>> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let path_key = normalize_exe_path_key(path);
    if let Some(existing) = state.read().icons.get_touch(&path_key) {
        state.write().icons.in_flight.remove(&path_key);
        return Some(existing);
    }

    let raw_icon = extract_small_icon_rgba(path);
    let mut guard = state.write();
    let (stored, evicted) = guard.icons.insert_extracted(path_key.clone(), raw_icon);
    for evicted_key in evicted {
        update_metadata_icon_for_path(&mut guard, &evicted_key, None);
    }
    if let Some(ref shared) = stored {
        update_metadata_icon_for_path(&mut guard, &path_key, Some(Arc::clone(shared)));
    }
    guard
        .icons
        .icon_pool
        .retain(|_, arc| Arc::strong_count(arc) > 1);
    stored
}

fn resolve_and_store(
    state: &RwLock<CacheState>,
    key: ProcessKey,
    lazy_icons: bool,
) -> Arc<ProcessMetadata> {
    let exe_path = query_process_exe_path(key.pid);
    let (username, elevated) = query_process_account_info(key.pid);

    if let Some(path) = &exe_path {
        let path_key = normalize_exe_path_key(path);
        // Fast reuse across identical executables (e.g. multiple browser renderers).
        // IMPORTANT: Drop the read guard at the semicolon BEFORE acquiring `state.write()`.
        let existing = state.read().by_exe_path.get(&path_key).cloned();
        if let Some(existing) = existing {
            let mut guard = state.write();
            guard.by_process.insert(key, Arc::clone(&existing));
            guard.by_process_user.insert(key, username);
            guard.by_process_elevated.insert(key, elevated);
            guard.in_flight.remove(&key);
            return existing;
        }

        let mut meta = query_version_info(path);
        meta.exe_path = Some(path.clone());

        let eager_raw_icon = if lazy_icons || state.read().icons.get_touch(&path_key).is_some() {
            None
        } else {
            extract_small_icon_rgba(path)
        };

        let mut guard = state.write();
        let mut evicted_keys = Vec::new();
        if let Some(existing_icon) = guard.icons.get_touch(&path_key) {
            meta.icon = Some(existing_icon);
        } else if !lazy_icons {
            let (stored, evicted) = guard
                .icons
                .insert_extracted(path_key.clone(), eager_raw_icon);
            meta.icon = stored;
            evicted_keys = evicted;
        }
        for evicted_key in evicted_keys {
            update_metadata_icon_for_path(&mut guard, &evicted_key, None);
        }
        if !lazy_icons {
            guard
                .icons
                .icon_pool
                .retain(|_, arc| Arc::strong_count(arc) > 1);
        }

        let arc = Arc::new(meta);
        guard.by_exe_path.insert(path_key, Arc::clone(&arc));
        guard.by_process.insert(key, Arc::clone(&arc));
        guard.by_process_user.insert(key, username);
        guard.by_process_elevated.insert(key, elevated);
        guard.in_flight.remove(&key);
        return arc;
    }

    // Negative cache entry so we don't repeatedly fail on PPL/kernel processes every tick.
    let empty = Arc::new(ProcessMetadata::default());
    let mut guard = state.write();
    guard.by_process.insert(key, Arc::clone(&empty));
    guard.by_process_user.insert(key, username);
    guard.by_process_elevated.insert(key, elevated);
    guard.in_flight.remove(&key);
    empty
}

/// Queries the Windows account username (e.g. `"zakur"` or `"SYSTEM"`) owning `pid`.
#[must_use]
pub fn query_process_username(pid: u32) -> Option<String> {
    query_process_account_info(pid).0
}

/// Queries the Windows account username and token elevation status (`TokenElevation`) for
/// `pid` in a single `OpenProcessToken(TOKEN_QUERY)` pass.
#[must_use]
pub fn query_process_account_info(pid: u32) -> (Option<String>, Option<bool>) {
    if pid == 0 || pid == 4 {
        return (Some("SYSTEM".to_string()), Some(true));
    }
    // SAFETY: Limited read-only process handle.
    let raw_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let Some(proc_handle) = OwnedHandle::new(raw_proc) else {
        return (None, None);
    };

    let mut raw_token = null_mut();
    // SAFETY: Valid owned process handle; `raw_token` is output storage.
    if unsafe { OpenProcessToken(proc_handle.raw(), TOKEN_QUERY, &mut raw_token) } == 0 {
        return (None, None);
    }
    let Some(token) = OwnedHandle::new(raw_token) else {
        return (None, None);
    };

    let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut elev_len = 0u32;
    // SAFETY: `elev` is stack-allocated `TOKEN_ELEVATION` with matching byte size.
    let elevated = if unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            (&raw mut elev).cast::<c_void>(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut elev_len,
        )
    } != 0
        && (elev_len as usize) >= size_of::<TOKEN_ELEVATION>()
    {
        Some(elev.TokenIsElevated != 0)
    } else {
        None
    };

    let mut needed = 0u32;
    // SAFETY: First call queries required buffer size for `TokenUser`.
    unsafe {
        GetTokenInformation(token.raw(), TokenUser, null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed > 64 * 1024 {
        return (None, elevated);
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
        return (None, elevated);
    }
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return (None, elevated);
    }
    // SAFETY: `buf` begins with a valid `TOKEN_USER` structure populated by Windows.
    let token_user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
    let sid = token_user.User.Sid;
    if sid.is_null() {
        return (None, elevated);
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
        return (None, elevated);
    }
    let account = from_wide_null(&name_buf[..(name_len as usize).min(name_buf.len())]);
    let username = if account.is_empty() {
        None
    } else {
        Some(account)
    };
    (username, elevated)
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

    Some(IconImage {
        width,
        height,
        rgba: bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn resolves_current_process_exe_path_and_system_exe_metadata() {
        let own_pid = std::process::id();
        let path = query_process_exe_path(own_pid).expect("own exe path must be queryable");
        assert!(path.exists());

        let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
        if cmd.exists() {
            let meta = query_version_info(&cmd);
            assert!(
                meta.company_name
                    .as_deref()
                    .unwrap_or_default()
                    .contains("Microsoft"),
                "expected Microsoft company name on cmd.exe, got {:?}",
                meta.company_name
            );
            let icon = extract_small_icon_rgba(&cmd);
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
        assert!(cache.is_lazy_icons());
        let key = ProcessKey {
            pid: std::process::id(),
            create_time_100ns: 1,
        };
        let m1 = cache.resolve_now(key);
        assert!(m1.exe_path.is_some());
        assert!(
            m1.icon.is_none(),
            "lazy mode must not eagerly extract shell icons during metadata resolution"
        );
        assert_eq!(cache.cached_icon_count(), 0);
        let m2 = cache
            .get_or_enqueue(key)
            .expect("second lookup must hit cache");
        assert!(Arc::ptr_eq(&m1, &m2));
    }

    #[test]
    fn lazy_icon_request_extracts_on_demand_and_updates_metadata() {
        let cache = ProcessMetadataCache::new_lazy();
        let key = ProcessKey {
            pid: std::process::id(),
            create_time_100ns: 42,
        };
        let initial = cache.resolve_now(key);
        let exe_path = initial.exe_path.clone().expect("own exe path");
        assert!(initial.icon.is_none());
        assert!(cache.get_cached_icon(&exe_path).is_none());

        cache.request_icon(&exe_path);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut extracted = None;
        while Instant::now() < deadline {
            if let Some(icon) = cache.get_cached_icon(&exe_path) {
                extracted = Some(icon);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        let icon = extracted.expect("on-demand lazy icon request must resolve");
        assert!(icon.width > 0 && icon.height > 0);
        assert_eq!(cache.cached_icon_count(), 1);

        let refreshed = cache
            .get_or_enqueue(key)
            .expect("cached process metadata must reflect newly loaded icon");
        assert!(
            refreshed
                .icon
                .as_ref()
                .is_some_and(|ic| Arc::ptr_eq(ic, &icon))
        );
    }

    #[test]
    fn bounded_icon_store_evicts_least_recently_used_and_deduplicates() {
        let make_icon = |seed: u8| IconImage {
            width: 2,
            height: 2,
            rgba: vec![seed; 16],
        };

        let mut store = BoundedIconStore::new(2);
        let (a1, ev1) = store.insert_extracted("c:\\a.exe".to_string(), Some(make_icon(1)));
        assert!(a1.is_some() && ev1.is_empty());

        let (b1, ev2) = store.insert_extracted("c:\\b.exe".to_string(), Some(make_icon(2)));
        assert!(b1.is_some() && ev2.is_empty());
        assert_eq!(store.len(), 2);

        // Touch `a.exe` so `b.exe` becomes the least recently used entry.
        assert!(store.get_touch("c:\\a.exe").is_some());

        // Inserting `c.exe` must evict `b.exe` while preserving `a.exe` and `c.exe`.
        let (c1, ev3) = store.insert_extracted("c:\\c.exe".to_string(), Some(make_icon(3)));
        assert!(c1.is_some());
        assert_eq!(ev3, vec!["c:\\b.exe".to_string()]);
        assert_eq!(store.len(), 2);
        assert!(store.get_touch("c:\\a.exe").is_some());
        assert!(store.get_touch("c:\\b.exe").is_none());
        assert!(store.get_touch("c:\\c.exe").is_some());

        // Identical icon pixels share the same `Arc<IconImage>` via FNV-1a content pool.
        let (d1, _) = store.insert_extracted("c:\\d.exe".to_string(), Some(make_icon(3)));
        assert!(Arc::ptr_eq(
            d1.as_ref().expect("d icon"),
            c1.as_ref().expect("c icon")
        ));
    }

    #[test]
    fn global_lazy_icon_api_loads_system_exe_icon() {
        let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
        if !cmd.exists() {
            return;
        }
        let _ = get_or_request_icon_for_path(&cmd);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut loaded = None;
        while Instant::now() < deadline {
            if let Some(icon) = get_cached_icon_for_path(&cmd) {
                loaded = Some(icon);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            loaded.is_some(),
            "global lazy icon API must extract cmd.exe icon asynchronously"
        );
        assert!(cached_global_icon_count() >= 1);
        assert!(cached_global_icon_count() <= MAX_CACHED_ICONS);
    }
}
