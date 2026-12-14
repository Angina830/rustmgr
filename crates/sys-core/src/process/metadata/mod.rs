//! Asynchronous background metadata cache for executable paths, version strings, and
//! lazy on-demand RGBA PE icons.
//!
//! Keeps disk I/O (`GetFileVersionInfoW`, `PrivateExtractIconsW`, GDI bitmap conversion)
//! completely off the fast `NtQuerySystemInformation` polling thread, and avoids
//! eagerly extracting icons for hundreds of unseen background processes.

mod shell_icon;
#[cfg(test)]
mod tests;
mod win32_info;

pub use shell_icon::extract_small_icon_rgba;
pub use win32_info::{
    query_process_account_info, query_process_exe_path, query_process_username, query_version_info,
};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender, TrySendError, bounded};
use parking_lot::{Mutex, RwLock};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::process::types::{IconImage, ProcessKey, ProcessMetadata};

pub(super) const MAX_PENDING_REQUESTS: usize = 512;
pub(super) const MAX_PENDING_ICON_REQUESTS: usize = 256;
pub(super) const MAX_PATH_CACHE_ENTRIES: usize = 256;
pub(super) const MAX_FAILED_ICON_PATHS: usize = 1024;
const ICON_WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum number of distinct executable paths retaining extracted RGBA icons simultaneously.
pub const MAX_CACHED_ICONS: usize = 192;

/// Optional callback invoked when newly requested icons finish extracting on the background worker.
pub type IconReadyCallback = Arc<dyn Fn() + Send + Sync>;

pub(super) struct CachedIconEntry {
    icon: Arc<IconImage>,
    last_used: AtomicU64,
}

/// Bounded LRU icon store with FNV-1a content-hash deduplication and negative caching.
///
/// Lookups take only a shared read lock (bumping `last_used` via an atomic counter),
/// keeping hot UI render paths contention-free while enforcing a strict memory cap.
pub(super) struct BoundedIconStore {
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

    fn clear(&mut self) {
        self.by_path.clear();
        self.by_path.shrink_to_fit();
        self.icon_pool.clear();
        self.icon_pool.shrink_to_fit();
        self.failed_paths.clear();
        self.failed_paths.shrink_to_fit();
        self.in_flight.clear();
        self.in_flight.shrink_to_fit();
    }
}

pub(super) struct CacheState {
    /// Maps `(pid, create_time)` -> resolved metadata (or negative cache entry for inaccessible processes).
    by_process: FxHashMap<ProcessKey, Arc<ProcessMetadata>>,
    /// Maps `(pid, create_time)` -> resolved owner username (interned `Arc<str>`).
    by_process_user: FxHashMap<ProcessKey, Option<Arc<str>>>,
    /// Interns repeated usernames across processes (e.g. `"SYSTEM"`, `"LOCAL SERVICE"`).
    username_intern: FxHashMap<Box<str>, Arc<str>>,
    /// Maps `(pid, create_time)` -> resolved token elevation (`Some(true)` = elevated).
    by_process_elevated: FxHashMap<ProcessKey, Option<bool>>,
    /// Deduplicates metadata across processes sharing the same executable path (lowercase key).
    by_exe_path: FxHashMap<String, Arc<ProcessMetadata>>,
    /// Bounded LRU cache of extracted icons (`None` in lazy mode so zero store memory is allocated).
    icons: Option<BoundedIconStore>,
    /// Tracks process keys currently queued or in-flight to prevent duplicate work.
    in_flight: FxHashSet<ProcessKey>,
}

impl CacheState {
    fn new(lazy_icons: bool, max_icons: usize) -> Self {
        Self {
            by_process: FxHashMap::default(),
            by_process_user: FxHashMap::default(),
            username_intern: FxHashMap::default(),
            by_process_elevated: FxHashMap::default(),
            by_exe_path: FxHashMap::default(),
            icons: (!lazy_icons).then(|| BoundedIconStore::new(max_icons)),
            in_flight: FxHashSet::default(),
        }
    }

    fn intern_username(&mut self, username: Option<String>) -> Option<Arc<str>> {
        let name = username?;
        if let Some(existing) = self.username_intern.get(name.as_str()) {
            return Some(Arc::clone(existing));
        }
        let arc: Arc<str> = Arc::from(name.as_str());
        if self.username_intern.len() < 128 {
            self.username_intern
                .insert(name.into_boxed_str(), Arc::clone(&arc));
        }
        Some(arc)
    }
}

fn system_username_arc() -> Arc<str> {
    static SYSTEM_NAME: OnceLock<Arc<str>> = OnceLock::new();
    Arc::clone(SYSTEM_NAME.get_or_init(|| Arc::from("SYSTEM")))
}

/// Asynchronous cache resolving process executable paths, version strings, and
/// (lazily by default) bounded RGBA icons.
pub struct ProcessMetadataCache {
    state: Arc<RwLock<CacheState>>,
    shutdown: Arc<AtomicBool>,
    meta_tx: Option<Sender<ProcessKey>>,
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
    /// icons as processes are discovered, still bounded to [`MAX_CACHED_ICONS`]).
    #[must_use]
    pub fn new_eager() -> Self {
        Self::with_options(false, MAX_CACHED_ICONS)
    }

    /// Spawns a metadata cache with explicit icon laziness and LRU capacity settings.
    #[must_use]
    pub fn with_options(lazy_icons: bool, max_icons: usize) -> Self {
        let state = Arc::new(RwLock::new(CacheState::new(lazy_icons, max_icons)));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (meta_tx, meta_rx) = bounded::<ProcessKey>(MAX_PENDING_REQUESTS);

        let state_worker = Arc::clone(&state);
        let shutdown_worker = Arc::clone(&shutdown);
        let worker = thread::Builder::new()
            .name("rustmgr-metadata".to_string())
            .spawn(move || {
                while !shutdown_worker.load(Ordering::Acquire) {
                    let Ok(key) = meta_rx.recv() else {
                        break;
                    };
                    if shutdown_worker.load(Ordering::Acquire) {
                        break;
                    }
                    resolve_and_store(&state_worker, key, lazy_icons);
                }
            })
            .ok();

        Self {
            state,
            shutdown,
            meta_tx: Some(meta_tx),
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
    ) -> (Option<Arc<ProcessMetadata>>, Option<Arc<str>>) {
        let (meta, user, _) = self.get_or_enqueue_with_identity(key);
        (meta, user)
    }

    /// Non-blocking cache lookup returning executable metadata, resolved account username,
    /// and token elevation flag (`Some(true)` = elevated).
    #[must_use]
    pub fn get_or_enqueue_with_identity(
        &self,
        key: ProcessKey,
    ) -> (Option<Arc<ProcessMetadata>>, Option<Arc<str>>, Option<bool>) {
        if key.pid == 0 || key.pid == 4 {
            return (None, Some(system_username_arc()), Some(true));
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

    /// Non-blocking O(1) lookup of an already-extracted icon for `exe_path` (updates LRU recency).
    #[must_use]
    pub fn get_cached_icon(&self, exe_path: impl AsRef<Path>) -> Option<Arc<IconImage>> {
        let path = exe_path.as_ref();
        if path.as_os_str().is_empty() {
            return None;
        }
        let path_key = normalize_exe_path_key(path);
        self.state.read().icons.as_ref()?.get_touch(&path_key)
    }

    /// Synchronously extracts and caches the small PE icon for `exe_path` when eager icon
    /// storage is enabled (updating any cached [`ProcessMetadata`] entries referencing that path).
    #[must_use]
    pub fn resolve_icon_now(&self, exe_path: impl AsRef<Path>) -> Option<Arc<IconImage>> {
        resolve_icon_and_store(&self.state, exe_path.as_ref())
    }

    /// Returns the number of executable paths currently holding cached icons.
    #[must_use]
    pub fn cached_icon_count(&self) -> usize {
        self.state
            .read()
            .icons
            .as_ref()
            .map_or(0, BoundedIconStore::len)
    }

    /// Enforces the bounded LRU icon capacity and trims unreferenced deduplicated bitmaps.
    pub fn evict_icons_if_needed(&self) {
        let mut guard = self.state.write();
        let Some(icons) = guard.icons.as_mut() else {
            return;
        };
        let evicted = icons.evict_if_needed();
        icons.icon_pool.retain(|_, arc| Arc::strong_count(arc) > 1);
        for evicted_key in evicted {
            update_metadata_icon_for_path(&mut guard, &evicted_key, None);
        }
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
        if guard.username_intern.len() > 64 {
            guard
                .username_intern
                .retain(|_, arc| Arc::strong_count(arc) > 1);
        }
        if guard.by_exe_path.len() > MAX_PATH_CACHE_ENTRIES {
            // Only evict unreferenced exe paths so live processes keep stable Arc pointers.
            guard
                .by_exe_path
                .retain(|_, arc| Arc::strong_count(arc) > 1);
        }
        let evicted = if let Some(icons) = guard.icons.as_mut() {
            let evicted = icons.evict_if_needed();
            icons.icon_pool.retain(|_, arc| Arc::strong_count(arc) > 1);
            evicted
        } else {
            Vec::new()
        };
        for evicted_key in evicted {
            update_metadata_icon_for_path(&mut guard, &evicted_key, None);
        }
    }

    /// Prunes unreferenced cached paths/usernames, clears optional eager icons, and shrinks
    /// hash table capacities to release idle memory.
    pub fn trim_caches(&self) {
        let mut guard = self.state.write();
        guard
            .by_exe_path
            .retain(|_, arc| Arc::strong_count(arc) > 1);
        guard.by_exe_path.shrink_to_fit();
        guard.by_process.shrink_to_fit();
        guard.by_process_user.shrink_to_fit();
        guard.by_process_elevated.shrink_to_fit();
        guard.in_flight.shrink_to_fit();
        guard
            .username_intern
            .retain(|_, arc| Arc::strong_count(arc) > 1);
        guard.username_intern.shrink_to_fit();
        if let Some(icons) = guard.icons.as_mut() {
            icons.clear();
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
        // Drop sender BEFORE joining so a sleeping `recv` wakes immediately.
        drop(self.meta_tx.take());
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Process-wide lazy icon service for UI frontends (`uniform_list` visible rows)
// ---------------------------------------------------------------------------

pub(super) static ICON_READY_CALLBACK: RwLock<Option<IconReadyCallback>> = RwLock::new(None);
static GLOBAL_LAZY_ICON_CACHE: OnceLock<GlobalLazyIconCache> = OnceLock::new();

pub(super) struct GlobalLazyIconCache {
    store: Arc<RwLock<BoundedIconStore>>,
    worker_tx: Arc<Mutex<Option<Sender<PathBuf>>>>,
}

impl GlobalLazyIconCache {
    fn init() -> Self {
        Self {
            store: Arc::new(RwLock::new(BoundedIconStore::new(MAX_CACHED_ICONS))),
            worker_tx: Arc::new(Mutex::new(None)),
        }
    }

    fn spawn_worker(
        store_worker: Arc<RwLock<BoundedIconStore>>,
        worker_tx: Arc<Mutex<Option<Sender<PathBuf>>>>,
    ) -> Option<Sender<PathBuf>> {
        let (tx, rx) = bounded::<PathBuf>(MAX_PENDING_ICON_REQUESTS);
        thread::Builder::new()
            .name("rustmgr-lazy-icons".to_string())
            .spawn(move || {
                let mut newly_ready = 0usize;
                loop {
                    let path = match rx.recv_timeout(ICON_WORKER_IDLE_TIMEOUT) {
                        Ok(path) => path,
                        Err(RecvTimeoutError::Timeout) => {
                            let mut tx_guard = worker_tx.lock();
                            if let Ok(path) = rx.try_recv() {
                                path
                            } else {
                                // Clear the sender under lock before exiting so no future
                                // `request()` can push into an orphaned channel.
                                *tx_guard = None;
                                break;
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    };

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
            })
            .ok()
            .map(|_| tx)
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

        let mut tx_guard = self.worker_tx.lock();
        {
            let mut guard = self.store.write();
            if guard.get_touch(&path_key).is_some() || guard.should_skip_enqueue(&path_key) {
                return;
            }
            if !guard.in_flight.insert(path_key.clone()) {
                return;
            }
        }

        let sent = if let Some(tx) = tx_guard.as_ref() {
            match tx.try_send(path.to_path_buf()) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    self.store.write().in_flight.remove(&path_key);
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            }
        } else {
            false
        };

        if !sent {
            if let Some(new_tx) =
                Self::spawn_worker(Arc::clone(&self.store), Arc::clone(&self.worker_tx))
            {
                if new_tx.try_send(path.to_path_buf()).is_err() {
                    self.store.write().in_flight.remove(&path_key);
                }
                *tx_guard = Some(new_tx);
            } else {
                *tx_guard = None;
                self.store.write().in_flight.remove(&path_key);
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

pub(super) fn global_lazy_icon_cache() -> &'static GlobalLazyIconCache {
    GLOBAL_LAZY_ICON_CACHE.get_or_init(GlobalLazyIconCache::init)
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
    GLOBAL_LAZY_ICON_CACHE
        .get()
        .map_or(0, |cache| cache.store.read().len())
}

/// Clears all cached bitmaps, failed paths, and in-flight entries in the process-wide
/// lazy icon cache, shrinking its hash maps back to zero capacity.
pub fn clear_global_icon_cache() {
    if let Some(cache) = GLOBAL_LAZY_ICON_CACHE.get() {
        cache.store.write().clear();
    }
}

pub(super) fn normalize_exe_path_key(path: &Path) -> String {
    path.to_string_lossy().to_ascii_lowercase()
}

pub(super) fn update_metadata_icon_for_path(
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

pub(super) fn resolve_icon_and_store(
    state: &RwLock<CacheState>,
    path: &Path,
) -> Option<Arc<IconImage>> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let path_key = normalize_exe_path_key(path);
    {
        let guard = state.read();
        let icons = guard.icons.as_ref()?;
        if let Some(existing) = icons.get_touch(&path_key) {
            drop(guard);
            if let Some(icons_w) = state.write().icons.as_mut() {
                icons_w.in_flight.remove(&path_key);
            }
            return Some(existing);
        }
    }

    let raw_icon = extract_small_icon_rgba(path);
    let mut guard = state.write();
    let (stored, evicted) = {
        let icons = guard.icons.as_mut()?;
        let (stored, evicted) = icons.insert_extracted(path_key.clone(), raw_icon);
        icons.icon_pool.retain(|_, arc| Arc::strong_count(arc) > 1);
        (stored, evicted)
    };
    for evicted_key in evicted {
        update_metadata_icon_for_path(&mut guard, &evicted_key, None);
    }
    if let Some(ref shared) = stored {
        update_metadata_icon_for_path(&mut guard, &path_key, Some(Arc::clone(shared)));
    }
    stored
}

pub(super) fn resolve_and_store(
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
            let interned_user = guard.intern_username(username);
            guard.by_process.insert(key, Arc::clone(&existing));
            guard.by_process_user.insert(key, interned_user);
            guard.by_process_elevated.insert(key, elevated);
            guard.in_flight.remove(&key);
            return existing;
        }

        let mut meta = query_version_info(path);
        meta.exe_path = Some(path.clone());

        let has_cached_icon = state
            .read()
            .icons
            .as_ref()
            .is_some_and(|icons| icons.get_touch(&path_key).is_some());
        let eager_raw_icon = if lazy_icons || has_cached_icon {
            None
        } else {
            extract_small_icon_rgba(path)
        };

        let mut guard = state.write();
        let mut evicted_keys = Vec::new();
        if let Some(icons) = guard.icons.as_mut() {
            if let Some(existing_icon) = icons.get_touch(&path_key) {
                meta.icon = Some(existing_icon);
            } else if !lazy_icons {
                let (stored, evicted) = icons.insert_extracted(path_key.clone(), eager_raw_icon);
                meta.icon = stored;
                evicted_keys = evicted;
            }
            if !lazy_icons {
                icons.icon_pool.retain(|_, arc| Arc::strong_count(arc) > 1);
            }
        }
        for evicted_key in evicted_keys {
            update_metadata_icon_for_path(&mut guard, &evicted_key, None);
        }

        let interned_user = guard.intern_username(username);
        let arc = Arc::new(meta);
        guard.by_exe_path.insert(path_key, Arc::clone(&arc));
        guard.by_process.insert(key, Arc::clone(&arc));
        guard.by_process_user.insert(key, interned_user);
        guard.by_process_elevated.insert(key, elevated);
        guard.in_flight.remove(&key);
        return arc;
    }

    // Negative cache entry so we don't repeatedly fail on PPL/kernel processes every tick.
    let empty = Arc::new(ProcessMetadata::default());
    let mut guard = state.write();
    let interned_user = guard.intern_username(username);
    guard.by_process.insert(key, Arc::clone(&empty));
    guard.by_process_user.insert(key, interned_user);
    guard.by_process_elevated.insert(key, elevated);
    guard.in_flight.remove(&key);
    empty
}

#[cfg(test)]
#[allow(unused_imports)]
mod test_imports {
    pub use crate::process::types::{IconImage, ProcessKey, ProcessMetadata};
    pub use crate::win32::handle::{OwnedGdiObject, OwnedHIcon, OwnedHandle};
    pub use crate::win32::strings::{from_wide_null, from_wide_ptr, to_wide_null};
    pub use crossbeam_channel::{Sender, TrySendError, bounded};
    pub use parking_lot::RwLock;
    pub use rustc_hash::{FxHashMap, FxHashSet};
    pub use std::ffi::c_void;
    pub use std::mem::size_of;
    pub use std::path::{Path, PathBuf};
    pub use std::ptr::{null, null_mut};
    pub use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    pub use std::sync::{Arc, OnceLock};
    pub use std::thread::{self, JoinHandle};
    pub use tracing::debug;
    pub use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW,
        ReleaseDC,
    };
    pub use windows_sys::Win32::Security::{
        GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TOKEN_ELEVATION, TOKEN_QUERY,
        TOKEN_USER, TokenElevation, TokenUser,
    };
    pub use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    pub use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    pub use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetIconInfo, ICONINFO, PrivateExtractIconsW,
    };
}
