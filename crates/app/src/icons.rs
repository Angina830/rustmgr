//! Cached conversion of `sys_core::process::IconImage` (RGBA8) into GPUI `RenderImage` (BGRA8).
//!
//! Caches GPU image handles by 64-bit FNV-1a content hash with an O(1) pointer fast-path,
//! without retaining source `Arc<IconImage>` pixel buffers, and bounds total entries with
//! explicit GPU texture cleanup via `Window::drop_image` on eviction or `clear()`.

use std::collections::VecDeque;
use std::sync::{Arc, Weak};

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

    fn clear(&mut self) {
        self.order.clear();
        self.order.shrink_to_fit();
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
    render: Arc<RenderImage>,
}

/// Bounded cache of executable icons uploaded to GPUI's GPU sprite atlas.
///
/// Uses an O(1) pointer fast-path (`by_ptr` storing `(content_hash, Weak<IconImage>)` so no
/// source RGBA buffers are pinned while still preventing ABA pointer reuse) backed by a 64-bit
/// FNV-1a content hash map (`entries`), releasing GPU textures via `Window::drop_image` on
/// eviction or [`IconCache::clear`].
#[derive(Default)]
pub struct IconCache {
    entries: FxHashMap<u64, CachedIcon>,
    by_ptr: FxHashMap<usize, (u64, Weak<IconImage>)>,
    lru: LruOrder,
}

impl IconCache {
    /// Creates an empty icon cache bounded to [`MAX_CACHED_ICONS`] GPU atlas textures.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn insert_or_lookup(
        &mut self,
        icon: &Arc<IconImage>,
    ) -> Option<(Arc<RenderImage>, Option<Arc<RenderImage>>)> {
        let ptr = Arc::as_ptr(icon) as usize;
        if let Some((key, weak)) = self.by_ptr.get(&ptr) {
            if weak.strong_count() > 0 {
                let key = *key;
                if let Some(cached) = self.entries.get(&key) {
                    self.lru.touch(key);
                    return Some((Arc::clone(&cached.render), None));
                }
            }
            self.by_ptr.remove(&ptr);
        }

        let key = icon.content_hash();
        if let Some(cached) = self.entries.get(&key) {
            self.by_ptr.insert(ptr, (key, Arc::downgrade(icon)));
            self.lru.touch(key);
            return Some((Arc::clone(&cached.render), None));
        }

        let render = icon_to_render_image(icon)?;
        let evicted_render = if let Some(oldest_key) = self.lru.insert(key)
            && let Some(evicted) = self.entries.remove(&oldest_key)
        {
            self.by_ptr
                .retain(|_, (v, weak)| *v != oldest_key && weak.strong_count() > 0);
            Some(evicted.render)
        } else {
            None
        };

        if self.by_ptr.len() >= MAX_CACHED_ICONS * 2 {
            self.by_ptr.retain(|_, (_, weak)| weak.strong_count() > 0);
        }
        self.by_ptr.insert(ptr, (key, Arc::downgrade(icon)));
        self.entries.insert(
            key,
            CachedIcon {
                render: Arc::clone(&render),
            },
        );
        Some((render, evicted_render))
    }

    /// Returns a cached [`RenderImage`] for `icon`, converting and caching on first lookup.
    pub fn get_or_insert(
        &mut self,
        icon: &Arc<IconImage>,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        let (render, evicted) = self.insert_or_lookup(icon)?;
        if let Some(evicted_render) = evicted {
            let _ = window.drop_image(evicted_render);
        }
        Some(render)
    }

    fn clear_entries(&mut self) -> Vec<Arc<RenderImage>> {
        let renders: Vec<Arc<RenderImage>> = self
            .entries
            .drain()
            .map(|(_, entry)| entry.render)
            .collect();
        self.entries.shrink_to_fit();
        self.by_ptr.clear();
        self.by_ptr.shrink_to_fit();
        self.lru.clear();
        renders
    }

    /// Drops all cached GPU atlas textures via `Window::drop_image` and shrinks internal
    /// hash maps and LRU buffers to zero retained capacity.
    pub fn clear(&mut self, window: &mut Window) {
        for render in self.clear_entries() {
            let _ = window.drop_image(render);
        }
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

        lru.clear();
        assert_eq!(lru.len(), 0);
    }

    #[test]
    fn icon_cache_deduplicates_bounds_capacity_and_clears_entries() {
        let make_icon = |seed: u16| {
            Arc::new(IconImage {
                width: 1,
                height: 1,
                rgba: vec![
                    (seed & 0xFF) as u8,
                    ((seed >> 8) & 0xFF) as u8,
                    (seed.wrapping_add(2) & 0xFF) as u8,
                    0xFF,
                ],
            })
        };

        let mut cache = IconCache::new();
        let total = MAX_CACHED_ICONS + 16;
        let mut evicted_count = 0usize;
        for i in 0..total {
            let ic = make_icon(i as u16);
            let (_, evicted) = cache.insert_or_lookup(&ic).expect("valid icon");
            if evicted.is_some() {
                evicted_count += 1;
            }
        }
        assert_eq!(cache.entries.len(), MAX_CACHED_ICONS);
        assert_eq!(cache.lru.len(), MAX_CACHED_ICONS);
        assert_eq!(evicted_count, total - MAX_CACHED_ICONS);

        // Distinct Arc with identical RGBA content reuses the existing cached RenderImage.
        let dup_a = make_icon((total - 1) as u16);
        let dup_b = make_icon((total - 1) as u16);
        let (r_a, ev_a) = cache.insert_or_lookup(&dup_a).expect("cached hit");
        let (r_b, ev_b) = cache.insert_or_lookup(&dup_b).expect("content hash hit");
        assert!(ev_a.is_none());
        assert!(ev_b.is_none());
        assert!(Arc::ptr_eq(&r_a, &r_b));
        assert_eq!(cache.entries.len(), MAX_CACHED_ICONS);

        let drained = cache.clear_entries();
        assert_eq!(drained.len(), MAX_CACHED_ICONS);
        assert!(cache.entries.is_empty());
        assert!(cache.by_ptr.is_empty());
        assert_eq!(cache.lru.len(), 0);
    }
}
