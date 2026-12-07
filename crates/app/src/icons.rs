//! Cached conversion of `sys_core::process::IconImage` (RGBA8) into GPUI `RenderImage` (BGRA8).
//!
//! Caches GPU image handles by icon pointer identity while retaining strong `Arc<IconImage>`
//! references so addresses cannot be reused while cached, and bounds total entries with
//! explicit GPU texture cleanup via `Window::drop_image` on eviction.

use std::collections::VecDeque;
use std::sync::Arc;

use gpui::{RenderImage, Window};
use image::{Frame, RgbaImage};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use sys_core::process::IconImage;

const MAX_CACHED_ICONS: usize = 192;

/// Pure bounded LRU key tracker keeping at most `capacity` icon content hashes.
#[derive(Debug, Clone)]
struct LruOrder {
    capacity: usize,
    order: VecDeque<u64>,
}

impl Default for LruOrder {
    fn default() -> Self {
        Self::with_capacity(MAX_CACHED_ICONS)
    }
}

impl LruOrder {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::with_capacity(capacity.min(MAX_CACHED_ICONS)),
        }
    }

    /// Marks an existing `key` as most-recently-used.
    fn touch(&mut self, key: u64) {
        if self.order.back().copied() == Some(key) {
            return;
        }
        if let Some(pos) = self.order.iter().position(|&k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key);
        }
    }

    /// Inserts a new `key` as most-recently-used, returning the evicted least-recently-used key
    /// if the cache was already at capacity.
    fn insert(&mut self, key: u64) -> Option<u64> {
        let evicted = if self.order.len() >= self.capacity {
            self.order.pop_front()
        } else {
            None
        };
        self.order.push_back(key);
        evicted
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.order.len()
    }
}

/// Converts straight RGBA8 pixels from `sys-core` into GPUI's expected BGRA8 `RenderImage`.
#[must_use]
pub fn icon_to_render_image(icon: &IconImage) -> Option<Arc<RenderImage>> {
    let expected = (icon.width as usize)
        .checked_mul(icon.height as usize)?
        .checked_mul(4)?;
    if icon.width == 0 || icon.height == 0 || icon.rgba.len() != expected {
        return None;
    }

    let mut bgra = icon.rgba.clone();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }

    let buffer = RgbaImage::from_raw(icon.width, icon.height, bgra)?;
    let frames = SmallVec::from_elem(Frame::new(buffer), 1);
    Some(Arc::new(RenderImage::new(frames)))
}

struct CachedIcon {
    source: Arc<IconImage>,
    render: Arc<RenderImage>,
}

/// Bounded cache of executable icons uploaded to GPUI's GPU sprite atlas.
///
/// Uses an O(1) pointer fast-path verified with [`Arc::ptr_eq`] (avoiding per-frame RGBA hashing)
/// backed by a 64-bit FNV-1a content hash map so restarted processes and executables sharing the
/// same Windows default icon always reuse the exact same GPU atlas tile instead of leaking pages.
#[derive(Default)]
pub struct IconCache {
    entries: FxHashMap<u64, CachedIcon>,
    by_ptr: FxHashMap<usize, u64>,
    lru: LruOrder,
}

impl IconCache {
    /// Creates an empty icon cache bounded to [`MAX_CACHED_ICONS`] GPU atlas textures.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a cached [`RenderImage`] for `icon`, converting and caching on first lookup.
    pub fn get_or_insert(
        &mut self,
        icon: &Arc<IconImage>,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        let ptr = Arc::as_ptr(icon) as usize;
        if let Some(&key) = self.by_ptr.get(&ptr)
            && let Some(cached) = self.entries.get(&key)
            && Arc::ptr_eq(&cached.source, icon)
        {
            self.lru.touch(key);
            return Some(Arc::clone(&cached.render));
        }

        let key = icon.content_hash();
        if let Some(cached) = self.entries.get_mut(&key) {
            let old_ptr = Arc::as_ptr(&cached.source) as usize;
            if self.by_ptr.get(&old_ptr).copied() == Some(key) {
                self.by_ptr.remove(&old_ptr);
            }
            cached.source = Arc::clone(icon);
            self.by_ptr.insert(ptr, key);
            self.lru.touch(key);
            return Some(Arc::clone(&cached.render));
        }

        let render = icon_to_render_image(icon)?;
        if let Some(oldest_key) = self.lru.insert(key)
            && let Some(evicted) = self.entries.remove(&oldest_key)
        {
            let evicted_ptr = Arc::as_ptr(&evicted.source) as usize;
            if self.by_ptr.get(&evicted_ptr).copied() == Some(oldest_key) {
                self.by_ptr.remove(&evicted_ptr);
            }
            let _ = window.drop_image(evicted.render);
        }

        self.by_ptr.insert(ptr, key);
        self.entries.insert(
            key,
            CachedIcon {
                source: Arc::clone(icon),
                render: Arc::clone(&render),
            },
        );
        Some(render)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_rgba_to_bgra_and_rejects_malformed_dimensions() {
        let valid = IconImage {
            width: 2,
            height: 1,
            rgba: vec![
                0x11, 0x22, 0x33, 0xFF, // pixel 0: R=0x11, G=0x22, B=0x33, A=0xFF
                0xAA, 0xBB, 0xCC, 0x80, // pixel 1
            ],
        };
        let img = icon_to_render_image(&valid).expect("valid icon must convert");
        let bytes = img.as_bytes(0).expect("frame 0 must exist");
        assert_eq!(bytes, &[0x33, 0x22, 0x11, 0xFF, 0xCC, 0xBB, 0xAA, 0x80]);

        let zero_dim = IconImage {
            width: 0,
            height: 16,
            rgba: vec![],
        };
        assert!(icon_to_render_image(&zero_dim).is_none());

        let short_buf = IconImage {
            width: 16,
            height: 16,
            rgba: vec![0; 10],
        };
        assert!(icon_to_render_image(&short_buf).is_none());
    }

    #[test]
    fn lru_order_bounds_entries_and_evicts_least_recently_used() {
        assert_eq!(MAX_CACHED_ICONS, 192);
        let mut lru = LruOrder::with_capacity(3);
        assert_eq!(lru.insert(1), None);
        assert_eq!(lru.insert(2), None);
        assert_eq!(lru.insert(3), None);
        assert_eq!(lru.len(), 3);

        // Touching 1 moves it to MRU, so 2 becomes LRU and gets evicted next.
        lru.touch(1);
        assert_eq!(lru.insert(4), Some(2));
        assert_eq!(lru.len(), 3);
        assert_eq!(lru.insert(5), Some(3));
        assert_eq!(lru.insert(6), Some(1));
        assert_eq!(lru.len(), 3);
    }
}
