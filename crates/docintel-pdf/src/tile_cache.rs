//! Bounded-byte O(1) LRU tile cache honoring [`DeviceTier`] memory budgets (`0.2.4`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use docintel_types::{DeviceTier, DocIntelError, DocIntelResult, PageIndex};

use crate::engine::RgbaImageBuffer;

/// Unique key identifying a rendered PDF tile in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    /// 128-bit content fingerprint from [`crate::PdfHandle::document_key`].
    pub document_key: u128,
    /// Zero-based PDF page index.
    pub page_index: PageIndex,
    /// Target DPI used to scale the page.
    pub dpi: u16,
    /// Zero-based tile column index.
    pub col: u32,
    /// Zero-based tile row index.
    pub row: u32,
    /// Nominal tile edge size in pixels.
    pub tile_size_px: u32,
}

/// Snapshot of runtime cache occupancy and hit/miss counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TileCacheStats {
    /// Number of tiles currently cached.
    pub entry_count: usize,
    /// Total RGBA pixel bytes currently resident in cache.
    pub resident_bytes: usize,
    /// Hard upper memory limit in bytes.
    pub max_bytes: usize,
    /// Cumulative cache hits.
    pub hits: u64,
    /// Cumulative cache misses.
    pub misses: u64,
    /// Cumulative LRU evictions triggered by capacity pressure.
    pub evictions: u64,
}

struct LruNode {
    key: TileKey,
    value: Arc<RgbaImageBuffer>,
    bytes: usize,
    prev: Option<usize>,
    next: Option<usize>,
}

struct LruTileStore {
    max_bytes: usize,
    resident_bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
    index: HashMap<TileKey, usize>,
    nodes: Vec<Option<LruNode>>,
    free_slots: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl LruTileStore {
    fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            resident_bytes: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            index: HashMap::new(),
            nodes: Vec::new(),
            free_slots: Vec::new(),
            head: None,
            tail: None,
        }
    }

    fn detach(&mut self, slot: usize) {
        let (prev, next) = match self.nodes.get(slot).and_then(|n| n.as_ref()) {
            Some(node) => (node.prev, node.next),
            None => return,
        };

        if let Some(p) = prev {
            if let Some(Some(p_node)) = self.nodes.get_mut(p) {
                p_node.next = next;
            }
        } else {
            self.head = next;
        }

        if let Some(n) = next {
            if let Some(Some(n_node)) = self.nodes.get_mut(n) {
                n_node.prev = prev;
            }
        } else {
            self.tail = prev;
        }

        if let Some(Some(node)) = self.nodes.get_mut(slot) {
            node.prev = None;
            node.next = None;
        }
    }

    fn attach_front(&mut self, slot: usize) {
        let old_head = self.head;
        if let Some(Some(node)) = self.nodes.get_mut(slot) {
            node.prev = None;
            node.next = old_head;
        }
        if let Some(h) = old_head {
            if let Some(Some(h_node)) = self.nodes.get_mut(h) {
                h_node.prev = Some(slot);
            }
        } else {
            self.tail = Some(slot);
        }
        self.head = Some(slot);
    }

    fn move_to_front(&mut self, slot: usize) {
        if self.head == Some(slot) {
            return;
        }
        self.detach(slot);
        self.attach_front(slot);
    }

    fn remove_slot(&mut self, slot: usize) -> Option<TileKey> {
        self.detach(slot);
        let removed = self.nodes.get_mut(slot)?.take()?;
        self.resident_bytes = self.resident_bytes.saturating_sub(removed.bytes);
        self.index.remove(&removed.key);
        self.free_slots.push(slot);
        Some(removed.key)
    }

    fn get(&mut self, key: &TileKey) -> Option<Arc<RgbaImageBuffer>> {
        let Some(&slot) = self.index.get(key) else {
            self.misses = self.misses.saturating_add(1);
            return None;
        };
        self.move_to_front(slot);
        self.hits = self.hits.saturating_add(1);
        self.nodes
            .get(slot)
            .and_then(|n| n.as_ref())
            .map(|n| Arc::clone(&n.value))
    }

    fn insert(&mut self, key: TileKey, value: Arc<RgbaImageBuffer>) -> bool {
        let bytes = value.pixels_rgba.len();
        if bytes > self.max_bytes {
            // Do not evict existing valid tiles for an entry that cannot fit alone.
            return false;
        }

        if let Some(&existing_slot) = self.index.get(&key) {
            self.remove_slot(existing_slot);
        }

        while self.resident_bytes.saturating_add(bytes) > self.max_bytes {
            let Some(lru_slot) = self.tail else {
                break;
            };
            self.remove_slot(lru_slot);
            self.evictions = self.evictions.saturating_add(1);
        }

        let slot = if let Some(free) = self.free_slots.pop() {
            free
        } else {
            let next_idx = self.nodes.len();
            self.nodes.push(None);
            next_idx
        };

        self.nodes[slot] = Some(LruNode {
            key,
            value,
            bytes,
            prev: None,
            next: None,
        });
        self.index.insert(key, slot);
        self.resident_bytes = self.resident_bytes.saturating_add(bytes);
        self.attach_front(slot);
        true
    }

    fn invalidate_document(&mut self, document_key: u128) -> usize {
        let matching: Vec<(TileKey, usize)> = self
            .index
            .iter()
            .filter(|(k, _)| k.document_key == document_key)
            .map(|(k, &s)| (*k, s))
            .collect();

        let mut removed = 0_usize;
        for (_, slot) in matching {
            if self.remove_slot(slot).is_some() {
                removed += 1;
            }
        }
        removed
    }

    fn shrink_if_empty(&mut self) {
        if self.index.is_empty() {
            self.nodes.clear();
            self.nodes.shrink_to_fit();
            self.free_slots.clear();
            self.free_slots.shrink_to_fit();
            self.head = None;
            self.tail = None;
        }
    }

    fn trim_to_bytes(&mut self, target_bytes: usize) -> usize {
        let before = self.resident_bytes;
        while self.resident_bytes > target_bytes {
            let Some(lru_slot) = self.tail else {
                break;
            };
            self.remove_slot(lru_slot);
            self.evictions = self.evictions.saturating_add(1);
        }
        self.shrink_if_empty();
        before.saturating_sub(self.resident_bytes)
    }

    fn evict_far_pages(&mut self, document_key: u128, center_page: u32, keep_radius: u32) -> usize {
        let matching: Vec<usize> = self
            .index
            .iter()
            .filter(|(k, _)| {
                k.document_key == document_key && k.page_index.0.abs_diff(center_page) > keep_radius
            })
            .map(|(_, &s)| s)
            .collect();

        let mut removed = 0_usize;
        for slot in matching {
            if self.remove_slot(slot).is_some() {
                removed += 1;
                self.evictions = self.evictions.saturating_add(1);
            }
        }
        self.shrink_if_empty();
        removed
    }

    fn clear(&mut self) {
        self.index.clear();
        self.nodes.clear();
        self.nodes.shrink_to_fit();
        self.free_slots.clear();
        self.free_slots.shrink_to_fit();
        self.head = None;
        self.tail = None;
        self.resident_bytes = 0;
    }

    fn set_max_bytes(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes;
        while self.resident_bytes > self.max_bytes {
            let Some(lru_slot) = self.tail else {
                break;
            };
            self.remove_slot(lru_slot);
            self.evictions = self.evictions.saturating_add(1);
        }
    }

    fn stats(&self) -> TileCacheStats {
        TileCacheStats {
            entry_count: self.index.len(),
            resident_bytes: self.resident_bytes,
            max_bytes: self.max_bytes,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }
}

/// Thread-safe, bounded-byte O(1) LRU tile cache for rendered RGBA page tiles.
#[derive(Clone)]
pub struct TileCache {
    inner: Arc<Mutex<LruTileStore>>,
}

impl std::fmt::Debug for TileCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let stats = self.stats();
        f.debug_struct("TileCache")
            .field("entry_count", &stats.entry_count)
            .field("resident_bytes", &stats.resident_bytes)
            .field("max_bytes", &stats.max_bytes)
            .finish()
    }
}

impl TileCache {
    /// Creates a new [`TileCache`] bounded strictly to `max_bytes`.
    pub fn new(max_bytes: usize) -> DocIntelResult<Self> {
        if max_bytes == 0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_CACHE_BUDGET",
                "tile cache max_bytes must be non-zero",
            ));
        }
        Ok(Self {
            inner: Arc::new(Mutex::new(LruTileStore::new(max_bytes))),
        })
    }

    /// Creates a [`TileCache`] sized to [`DeviceTier::tile_cache_mb`].
    pub fn for_tier(tier: DeviceTier) -> Self {
        let mb = usize::try_from(tier.tile_cache_mb()).unwrap_or(96);
        let bytes = mb.saturating_mul(1024 * 1024);
        Self {
            inner: Arc::new(Mutex::new(LruTileStore::new(bytes.max(1)))),
        }
    }

    /// Retrieves a cached tile buffer in O(1) time and refreshes its LRU recency.
    pub fn get(&self, key: &TileKey) -> Option<Arc<RgbaImageBuffer>> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.get(key)
    }

    /// Inserts or updates a tile, evicting least-recently-used entries if needed to honor `max_bytes`.
    ///
    /// Returns `false` (leaving existing entries untouched) if `buffer` alone exceeds `max_bytes`.
    pub fn insert(&self, key: TileKey, buffer: Arc<RgbaImageBuffer>) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert(key, buffer)
    }

    /// Evicts all cached tiles belonging to `document_key` and returns the removed entry count.
    pub fn invalidate_document(&self, document_key: u128) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.invalidate_document(document_key)
    }

    /// Drops all cached entries.
    pub fn clear(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clear();
    }

    /// Updates the hard upper memory limit in bytes, evicting LRU tiles until within budget.
    pub fn set_max_bytes(&self, max_bytes: usize) -> DocIntelResult<()> {
        if max_bytes == 0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_CACHE_BUDGET",
                "tile cache max_bytes must be non-zero",
            ));
        }
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.set_max_bytes(max_bytes);
        Ok(())
    }

    /// Dynamically resizes this [`TileCache`] to [`DeviceTier::tile_cache_mb`], evicting
    /// least-recently-used tiles immediately if residency exceeds the new cap.
    pub fn resize_for_tier(&self, tier: DeviceTier) {
        let mb = usize::try_from(tier.tile_cache_mb()).unwrap_or(96);
        let bytes = mb.saturating_mul(1024 * 1024).max(1);
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.set_max_bytes(bytes);
    }

    /// Evicts least-recently-used tiles until residency is at most `target_bytes`
    /// without altering the configured `max_bytes` ceiling, returning evicted byte count (`4.2.1`).
    pub fn trim_to_bytes(&self, target_bytes: usize) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.trim_to_bytes(target_bytes)
    }

    /// Trims resident tiles down to `retain_pct` (`0..=100`) of `max_bytes` under memory/thermal
    /// pressure while preserving `max_bytes`, returning evicted byte count (`4.2.1`).
    pub fn trim_to_budget_pct(&self, retain_pct: u8) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let pct = usize::from(retain_pct.min(100));
        let target = guard.max_bytes.saturating_mul(pct) / 100;
        guard.trim_to_bytes(target)
    }

    /// Evicts cached tiles for `document_key` more than `keep_radius` pages away from `center_page`
    /// so rapid jumps across large PDFs keep RAM strictly bounded (`4.2.1`).
    pub fn evict_far_pages(&self, document_key: u128, center_page: u32, keep_radius: u32) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.evict_far_pages(document_key, center_page, keep_radius)
    }

    /// Returns current cache occupancy, hit/miss, and eviction counters.
    pub fn stats(&self) -> TileCacheStats {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.stats()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_tile(tag: u8, bytes_len: usize) -> Arc<RgbaImageBuffer> {
        Arc::new(RgbaImageBuffer {
            width: 1,
            height: u32::try_from(bytes_len / 4).unwrap_or(1),
            pixels_rgba: vec![tag; bytes_len],
        })
    }

    fn key(doc: u128, col: u32) -> TileKey {
        TileKey {
            document_key: doc,
            page_index: PageIndex(0),
            dpi: 150,
            col,
            row: 0,
            tile_size_px: 512,
        }
    }

    #[test]
    fn rejects_zero_budget_and_respects_device_tier_caps() {
        assert!(matches!(
            TileCache::new(0),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "INVALID_CACHE_BUDGET"
        ));
        assert_eq!(
            TileCache::for_tier(DeviceTier::LowResourceMobile)
                .stats()
                .max_bytes,
            96 * 1024 * 1024
        );
        assert_eq!(
            TileCache::for_tier(DeviceTier::StandardMobileOrLaptop)
                .stats()
                .max_bytes,
            256 * 1024 * 1024
        );
        assert_eq!(
            TileCache::for_tier(DeviceTier::HighSpecDesktop)
                .stats()
                .max_bytes,
            512 * 1024 * 1024
        );
    }

    #[test]
    fn lru_eviction_preserves_recently_accessed_tiles_and_respects_byte_budget(
    ) -> DocIntelResult<()> {
        let cache = TileCache::new(256)?;
        let k1 = key(1, 1);
        let k2 = key(1, 2);
        let k3 = key(1, 3);
        let k4 = key(2, 4);

        assert!(cache.insert(k1, dummy_tile(1, 100)));
        assert!(cache.insert(k2, dummy_tile(2, 100)));
        assert_eq!(cache.stats().resident_bytes, 200);

        // Touch k1 so k2 becomes the least-recently-used tile.
        let hit = cache.get(&k1);
        assert!(hit.is_some());
        assert_eq!(hit.as_ref().map(|b| b.pixels_rgba[0]), Some(1));

        // Inserting k3 (100 B) must evict k2 (100 B), leaving k1 + k3 = 200 B.
        assert!(cache.insert(k3, dummy_tile(3, 100)));
        assert_eq!(cache.stats().resident_bytes, 200);
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k3).is_some());

        // Oversized tile (> 256 B) is refused without clearing k1/k3.
        assert!(!cache.insert(k4, dummy_tile(9, 300)));
        assert_eq!(cache.stats().entry_count, 2);

        // Document-scoped invalidation clears doc 1 cleanly.
        assert!(cache.insert(k4, dummy_tile(4, 40)));
        assert_eq!(cache.invalidate_document(1), 2);
        assert_eq!(cache.stats().entry_count, 1);
        assert_eq!(cache.stats().resident_bytes, 40);
        assert!(cache.get(&k4).is_some());

        // Dynamic shrink via set_max_bytes / resize_for_tier evicts excess tiles.
        let tier_cache = TileCache::for_tier(DeviceTier::HighSpecDesktop);
        assert_eq!(tier_cache.stats().max_bytes, 512 * 1024 * 1024);
        assert!(tier_cache.insert(key(7, 1), dummy_tile(1, 2_000)));
        assert!(tier_cache.insert(key(7, 2), dummy_tile(2, 2_000)));
        tier_cache.set_max_bytes(2_500)?;
        let resized = tier_cache.stats();
        assert_eq!(resized.max_bytes, 2_500);
        assert!(resized.resident_bytes <= 2_500);
        assert_eq!(resized.evictions, 1);
        tier_cache.resize_for_tier(DeviceTier::LowResourceMobile);
        assert_eq!(tier_cache.stats().max_bytes, 96 * 1024 * 1024);
        Ok(())
    }

    #[test]
    fn pressure_trim_and_far_page_eviction_preserve_budget_and_reclaim_ram() -> DocIntelResult<()> {
        let cache = TileCache::new(10_000)?;
        for page in 0_u32..10 {
            let k = TileKey {
                document_key: 42,
                page_index: PageIndex(page),
                dpi: 150,
                col: 0,
                row: 0,
                tile_size_px: 512,
            };
            assert!(cache.insert(k, dummy_tile(page as u8, 500)));
        }
        assert_eq!(cache.stats().entry_count, 10);
        assert_eq!(cache.stats().resident_bytes, 5_000);

        // Jumping to page 5 with radius 1 evicts pages 0..=3 and 7..=9 (7 pages), keeping 4,5,6.
        let far_removed = cache.evict_far_pages(42, 5, 1);
        assert_eq!(far_removed, 7);
        assert_eq!(cache.stats().entry_count, 3);
        assert_eq!(cache.stats().resident_bytes, 1_500);

        // Trim to 10% of 10_000 B (1_000 B) preserves max_bytes=10_000 while evicting excess.
        let freed = cache.trim_to_budget_pct(10);
        assert_eq!(freed, 500);
        assert_eq!(cache.stats().max_bytes, 10_000);
        assert_eq!(cache.stats().resident_bytes, 1_000);

        // Critical memory pressure (`0%`) drains completely.
        let critical_freed = cache.trim_to_budget_pct(0);
        assert_eq!(critical_freed, 1_000);
        assert_eq!(cache.stats().entry_count, 0);
        assert_eq!(cache.stats().resident_bytes, 0);
        Ok(())
    }
}
