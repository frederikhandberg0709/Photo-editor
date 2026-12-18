use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::decoder::{
    DecodeMode, DecodeOptions, DecodedImage, DefaultImageDecoder, ImageDecoder, PixelFormat,
};
use crate::error::CoreError;
use crate::model::PhotoFormat;
use crate::store::atomic_write_json;

pub const DEFAULT_THUMBNAIL_LONG_EDGE_PX: u32 = 320;
pub const DEFAULT_PROXY_LONG_EDGE_PX: u32 = 2048;
pub const DEFAULT_THUMBNAIL_JPEG_QUALITY: u8 = 80;
pub const DEFAULT_PROXY_JPEG_QUALITY: u8 = 90;
pub const DEFAULT_MEMORY_CACHE_BUDGET_BYTES: u64 = 128 * 1024 * 1024;
pub const DEFAULT_DISK_CACHE_BUDGET_BYTES: u64 = 512 * 1024 * 1024;

/// Cached rendition tier generated from an immutable source photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImageTier {
    /// Small grid thumbnail (default `320 px` long edge) for instant Review scrolling.
    Thumbnail,
    /// Interactive editing proxy (default `2048 px` long edge) for editing and AI detection.
    Proxy,
}

impl ImageTier {
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Thumbnail => "thumbnails",
            Self::Proxy => "proxies",
        }
    }
}

/// Configurable budgets and target sizes for the multi-tier image cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheConfig {
    pub thumbnail_long_edge_px: u32,
    pub proxy_long_edge_px: u32,
    pub thumbnail_jpeg_quality: u8,
    pub proxy_jpeg_quality: u8,
    pub memory_budget_bytes: u64,
    pub disk_budget_bytes: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            thumbnail_long_edge_px: DEFAULT_THUMBNAIL_LONG_EDGE_PX,
            proxy_long_edge_px: DEFAULT_PROXY_LONG_EDGE_PX,
            thumbnail_jpeg_quality: DEFAULT_THUMBNAIL_JPEG_QUALITY,
            proxy_jpeg_quality: DEFAULT_PROXY_JPEG_QUALITY,
            memory_budget_bytes: DEFAULT_MEMORY_CACHE_BUDGET_BYTES,
            disk_budget_bytes: DEFAULT_DISK_CACHE_BUDGET_BYTES,
        }
    }
}

impl CacheConfig {
    pub fn sanitized(mut self) -> Self {
        self.thumbnail_long_edge_px = self.thumbnail_long_edge_px.clamp(32, 1024);
        self.proxy_long_edge_px = self.proxy_long_edge_px.clamp(256, 8192);
        self.thumbnail_jpeg_quality = self.thumbnail_jpeg_quality.clamp(40, 100);
        self.proxy_jpeg_quality = self.proxy_jpeg_quality.clamp(50, 100);
        self
    }

    pub const fn long_edge_for(&self, tier: ImageTier) -> u32 {
        match tier {
            ImageTier::Thumbnail => self.thumbnail_long_edge_px,
            ImageTier::Proxy => self.proxy_long_edge_px,
        }
    }

    pub const fn jpeg_quality_for(&self, tier: ImageTier) -> u8 {
        match tier {
            ImageTier::Thumbnail => self.thumbnail_jpeg_quality,
            ImageTier::Proxy => self.proxy_jpeg_quality,
        }
    }

    pub const fn decode_options_for(&self, tier: ImageTier, pixel_format: PixelFormat) -> DecodeOptions {
        match tier {
            ImageTier::Thumbnail => DecodeOptions {
                mode: DecodeMode::FastPreview,
                pixel_format,
                max_long_edge: Some(self.thumbnail_long_edge_px),
                apply_exif_orientation: true,
            },
            ImageTier::Proxy => DecodeOptions {
                mode: DecodeMode::FullQuality,
                pixel_format,
                max_long_edge: Some(self.proxy_long_edge_px),
                apply_exif_orientation: true,
            },
        }
    }
}

/// Unique key identifying a cached rendition of a source photo.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CacheKey {
    pub content_hash: String,
    pub tier: ImageTier,
    pub max_long_edge_px: u32,
}

impl CacheKey {
    pub fn new(content_hash: impl Into<String>, tier: ImageTier, max_long_edge_px: u32) -> Self {
        Self {
            content_hash: sanitize_cache_token(&content_hash.into()),
            tier,
            max_long_edge_px,
        }
    }

    fn storage_key(&self) -> String {
        format!(
            "{}_{}_{}",
            self.tier.dir_name(),
            self.content_hash,
            self.max_long_edge_px
        )
    }

    fn file_name(&self) -> String {
        format!("{}_{}.jpg", self.content_hash, self.max_long_edge_px)
    }

    fn icc_file_name(&self) -> String {
        format!("{}_{}.icc", self.content_hash, self.max_long_edge_px)
    }
}

/// Lightweight handle and metadata describing a cached thumbnail or proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedImageInfo {
    pub content_hash: String,
    pub tier: ImageTier,
    pub disk_path: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub exif_orientation: u8,
    pub from_memory_cache: bool,
    pub from_disk_cache: bool,
    pub used_embedded_preview: bool,
}

/// Live telemetry counters for memory and disk cache usage and evictions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CacheStats {
    pub memory_bytes: u64,
    pub memory_budget_bytes: u64,
    pub memory_entries: u32,
    pub disk_bytes: u64,
    pub disk_budget_bytes: u64,
    pub disk_entries: u32,
    pub memory_hits: u64,
    pub disk_hits: u64,
    pub misses: u64,
    pub memory_evictions: u64,
    pub disk_evictions: u64,
}

#[derive(Debug, Clone)]
struct MemoryEntry {
    image: Arc<DecodedImage>,
    bytes: u64,
    last_access_tick: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskEntry {
    key: CacheKey,
    relative_path: String,
    #[serde(default)]
    icc_relative_path: Option<String>,
    size_bytes: u64,
    width: u32,
    height: u32,
    original_width: u32,
    original_height: u32,
    exif_orientation: u8,
    used_embedded_preview: bool,
    last_access_tick: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedDiskIndex {
    version: u32,
    next_tick: u64,
    entries: Vec<DiskEntry>,
}

const CACHE_INDEX_VERSION: u32 = 1;

#[derive(Debug)]
struct CacheInner {
    config: CacheConfig,
    tick: u64,
    memory: HashMap<CacheKey, MemoryEntry>,
    memory_bytes: u64,
    disk: HashMap<String, DiskEntry>,
    disk_bytes: u64,
    memory_hits: u64,
    disk_hits: u64,
    misses: u64,
    memory_evictions: u64,
    disk_evictions: u64,
}

/// Thread-safe multi-tier (L1 in-memory LRU + L2 atomic disk LRU) thumbnail & proxy cache.
#[derive(Debug)]
pub struct ImageCache {
    cache_dir: Option<PathBuf>,
    inner: Mutex<CacheInner>,
}

impl ImageCache {
    /// Creates a new cache anchored at `cache_dir` (or memory-only if `cache_dir` is `None`).
    pub fn new(cache_dir: Option<PathBuf>, config: CacheConfig) -> Result<Self, CoreError> {
        let config = config.sanitized();
        let mut disk_entries: HashMap<String, DiskEntry> = HashMap::new();
        let mut disk_bytes = 0u64;
        let mut tick = 1u64;

        if let Some(ref dir) = cache_dir {
            std::fs::create_dir_all(dir.join(ImageTier::Thumbnail.dir_name()))?;
            std::fs::create_dir_all(dir.join(ImageTier::Proxy.dir_name()))?;

            let index_path = dir.join("cache_index.json");
            if let Ok(raw) = std::fs::read_to_string(&index_path) {
                if let Ok(persisted) = serde_json::from_str::<PersistedDiskIndex>(&raw) {
                    if persisted.version == CACHE_INDEX_VERSION {
                        tick = persisted.next_tick.max(1);
                        for entry in persisted.entries {
                            let full_path = dir.join(&entry.relative_path);
                            if let Ok(meta) = std::fs::metadata(&full_path) {
                                if meta.is_file() {
                                    let icc_size = entry
                                        .icc_relative_path
                                        .as_ref()
                                        .and_then(|p| std::fs::metadata(dir.join(p)).ok())
                                        .map_or(0, |m| m.len());
                                    let mut reconciled = entry;
                                    reconciled.size_bytes = meta.len() + icc_size;
                                    disk_bytes += reconciled.size_bytes;
                                    disk_entries.insert(reconciled.key.storage_key(), reconciled);
                                }
                            }
                        }
                    }
                }
            }
        }

        let cache = Self {
            cache_dir,
            inner: Mutex::new(CacheInner {
                config,
                tick,
                memory: HashMap::new(),
                memory_bytes: 0,
                disk: disk_entries,
                disk_bytes,
                memory_hits: 0,
                disk_hits: 0,
                misses: 0,
                memory_evictions: 0,
                disk_evictions: 0,
            }),
        };

        cache.enforce_budgets()?;
        Ok(cache)
    }

    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
    }

    pub fn config(&self) -> CacheConfig {
        self.inner
            .lock()
            .expect("image cache mutex poisoned")
            .config
    }

    pub fn set_config(&self, config: CacheConfig) -> Result<(), CoreError> {
        {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            guard.config = config.sanitized();
        }
        self.enforce_budgets()
    }

    pub fn key_for(&self, content_hash: &str, tier: ImageTier) -> CacheKey {
        let edge = self.config().long_edge_for(tier);
        CacheKey::new(content_hash, tier, edge)
    }

    pub fn stats(&self) -> CacheStats {
        let guard = self.inner.lock().expect("image cache mutex poisoned");
        CacheStats {
            memory_bytes: guard.memory_bytes,
            memory_budget_bytes: guard.config.memory_budget_bytes,
            memory_entries: guard.memory.len() as u32,
            disk_bytes: guard.disk_bytes,
            disk_budget_bytes: guard.config.disk_budget_bytes,
            disk_entries: guard.disk.len() as u32,
            memory_hits: guard.memory_hits,
            disk_hits: guard.disk_hits,
            misses: guard.misses,
            memory_evictions: guard.memory_evictions,
            disk_evictions: guard.disk_evictions,
        }
    }

    /// Looks up a decoded image strictly in L1 memory cache.
    pub fn get_memory(&self, key: &CacheKey) -> Option<Arc<DecodedImage>> {
        let mut guard = self.inner.lock().expect("image cache mutex poisoned");
        guard.tick += 1;
        let now = guard.tick;
        if let Some(entry) = guard.memory.get_mut(key) {
            entry.last_access_tick = now;
            let img = Arc::clone(&entry.image);
            guard.memory_hits += 1;
            return Some(img);
        }
        None
    }

    /// Checks whether a ready rendition exists in L1 memory or L2 disk cache without decoding pixels.
    pub fn lookup_info(&self, key: &CacheKey) -> Option<CachedImageInfo> {
        let mut guard = self.inner.lock().expect("image cache mutex poisoned");
        guard.tick += 1;
        let now = guard.tick;
        let storage_key = key.storage_key();

        if let Some(mem_entry) = guard.memory.get_mut(key) {
            mem_entry.last_access_tick = now;
            let img = Arc::clone(&mem_entry.image);
            let disk_path = self.cache_dir.as_ref().and_then(|dir| {
                guard
                    .disk
                    .get(&storage_key)
                    .map(|d| dir.join(&d.relative_path))
                    .filter(|p| p.is_file())
            });
            guard.memory_hits += 1;
            return Some(CachedImageInfo {
                content_hash: key.content_hash.clone(),
                tier: key.tier,
                disk_path,
                width: img.width,
                height: img.height,
                original_width: img.original_width,
                original_height: img.original_height,
                exif_orientation: img.exif_orientation,
                from_memory_cache: true,
                from_disk_cache: false,
                used_embedded_preview: img.used_embedded_preview,
            });
        }

        if let Some(dir) = &self.cache_dir {
            let disk_info = guard.disk.get_mut(&storage_key).and_then(|entry| {
                let full_path = dir.join(&entry.relative_path);
                if full_path.is_file() {
                    entry.last_access_tick = now;
                    Some((
                        full_path,
                        entry.width,
                        entry.height,
                        entry.original_width,
                        entry.original_height,
                        entry.exif_orientation,
                        entry.used_embedded_preview,
                    ))
                } else {
                    None
                }
            });

            if let Some((
                full_path,
                width,
                height,
                original_width,
                original_height,
                exif_orientation,
                used_embedded_preview,
            )) = disk_info
            {
                guard.disk_hits += 1;
                return Some(CachedImageInfo {
                    content_hash: key.content_hash.clone(),
                    tier: key.tier,
                    disk_path: Some(full_path),
                    width,
                    height,
                    original_width,
                    original_height,
                    exif_orientation,
                    from_memory_cache: false,
                    from_disk_cache: true,
                    used_embedded_preview,
                });
            }
        }

        guard.misses += 1;
        None
    }

    /// Loads a decoded image from L1 memory cache or L2 disk cache (promoting disk hits into L1).
    pub fn get_or_load(
        &self,
        key: &CacheKey,
        pixel_format: PixelFormat,
    ) -> Result<Option<(Arc<DecodedImage>, CachedImageInfo)>, CoreError> {
        // 1. Check L1 memory cache.
        {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            guard.tick += 1;
            let now = guard.tick;
            if let Some(mem_entry) = guard.memory.get_mut(key) {
                mem_entry.last_access_tick = now;
                let img = Arc::clone(&mem_entry.image);
                let storage_key = key.storage_key();
                let disk_path = self.cache_dir.as_ref().and_then(|dir| {
                    guard
                        .disk
                        .get(&storage_key)
                        .map(|d| dir.join(&d.relative_path))
                        .filter(|p| p.is_file())
                });
                guard.memory_hits += 1;
                let out_img = if img.pixel_format == pixel_format {
                    img
                } else {
                    Arc::new(img.to_pixel_format(pixel_format))
                };
                let info = CachedImageInfo {
                    content_hash: key.content_hash.clone(),
                    tier: key.tier,
                    disk_path,
                    width: out_img.width,
                    height: out_img.height,
                    original_width: out_img.original_width,
                    original_height: out_img.original_height,
                    exif_orientation: out_img.exif_orientation,
                    from_memory_cache: true,
                    from_disk_cache: false,
                    used_embedded_preview: out_img.used_embedded_preview,
                };
                return Ok(Some((out_img, info)));
            }
        }

        // 2. Check L2 disk cache (perform file read & JPEG decode outside the mutex!).
        let disk_lookup = {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            guard.tick += 1;
            let now = guard.tick;
            let storage_key = key.storage_key();
            if let Some(dir) = &self.cache_dir {
                if let Some(entry) = guard.disk.get_mut(&storage_key) {
                    let full_path = dir.join(&entry.relative_path);
                    if full_path.is_file() {
                        entry.last_access_tick = now;
                        let icc_path = entry.icc_relative_path.as_ref().map(|p| dir.join(p));
                        Some((
                            full_path,
                            icc_path,
                            entry.original_width,
                            entry.original_height,
                            entry.exif_orientation,
                            entry.used_embedded_preview,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };

        let Some((
            full_path,
            icc_path,
            original_width,
            original_height,
            exif_orientation,
            used_embedded_preview,
        )) = disk_lookup
        else {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            guard.misses += 1;
            return Ok(None);
        };

        let jpeg_bytes = match std::fs::read(&full_path) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.remove_disk_entry(key);
                let mut guard = self.inner.lock().expect("image cache mutex poisoned");
                guard.misses += 1;
                return Ok(None);
            }
        };

        let opts = DecodeOptions {
            mode: DecodeMode::FullQuality,
            pixel_format,
            max_long_edge: None,
            apply_exif_orientation: false, // Cached JPEG is already oriented.
        };
        let mut decoded = match DefaultImageDecoder::new().decode_bytes(
            &jpeg_bytes,
            Some(PhotoFormat::Jpeg),
            &opts,
        ) {
            Ok(img) => img,
            Err(_) => {
                // Self-heal corrupt cache file.
                let _ = std::fs::remove_file(&full_path);
                self.remove_disk_entry(key);
                let mut guard = self.inner.lock().expect("image cache mutex poisoned");
                guard.misses += 1;
                return Ok(None);
            }
        };

        decoded.original_width = original_width;
        decoded.original_height = original_height;
        decoded.exif_orientation = exif_orientation;
        decoded.used_embedded_preview = used_embedded_preview;
        if let Some(icc_file) = icc_path {
            if let Ok(icc_bytes) = std::fs::read(icc_file) {
                if !icc_bytes.is_empty() {
                    decoded.icc_profile = Some(icc_bytes);
                }
            }
        }

        let arc_img = Arc::new(decoded);
        {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            guard.disk_hits += 1;
            insert_memory_locked(&mut guard, key.clone(), Arc::clone(&arc_img));
        }

        let info = CachedImageInfo {
            content_hash: key.content_hash.clone(),
            tier: key.tier,
            disk_path: Some(full_path),
            width: arc_img.width,
            height: arc_img.height,
            original_width: arc_img.original_width,
            original_height: arc_img.original_height,
            exif_orientation: arc_img.exif_orientation,
            from_memory_cache: false,
            from_disk_cache: true,
            used_embedded_preview: arc_img.used_embedded_preview,
        };
        Ok(Some((arc_img, info)))
    }

    /// Inserts a freshly decoded image into L1 memory and L2 disk cache, enforcing both LRU budgets.
    pub fn put(
        &self,
        key: CacheKey,
        image: Arc<DecodedImage>,
    ) -> Result<CachedImageInfo, CoreError> {
        let config = self.config();
        let quality = config.jpeg_quality_for(key.tier);

        // Encode & write disk artifact outside the lock to avoid blocking concurrent readers.
        let disk_artifact = if let Some(dir) = &self.cache_dir {
            if config.disk_budget_bytes > 0 {
                let tier_dir = dir.join(key.tier.dir_name());
                std::fs::create_dir_all(&tier_dir)?;
                let rel_jpg = format!("{}/{}", key.tier.dir_name(), key.file_name());
                let full_jpg = dir.join(&rel_jpg);
                let encoded = image.encode_jpeg(quality)?;
                atomic_write_bytes(&full_jpg, &encoded)?;

                let mut total_size = encoded.len() as u64;
                let icc_rel = if let Some(icc) = &image.icc_profile {
                    if !icc.is_empty() {
                        let rel = format!("{}/{}", key.tier.dir_name(), key.icc_file_name());
                        let full_icc = dir.join(&rel);
                        atomic_write_bytes(&full_icc, icc)?;
                        total_size += icc.len() as u64;
                        Some(rel)
                    } else {
                        None
                    }
                } else {
                    None
                };

                Some((rel_jpg, full_jpg, icc_rel, total_size))
            } else {
                None
            }
        } else {
            None
        };

        let mut evicted_files: Vec<PathBuf> = Vec::new();
        let mut persist_snapshot: Option<PersistedDiskIndex> = None;
        let mut final_disk_path: Option<PathBuf> = None;

        {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            insert_memory_locked(&mut guard, key.clone(), Arc::clone(&image));

            if let (Some(dir), Some((rel_jpg, full_jpg, icc_rel, size_bytes))) =
                (&self.cache_dir, disk_artifact)
            {
                let storage_key = key.storage_key();
                if let Some(old) = guard.disk.remove(&storage_key) {
                    guard.disk_bytes = guard.disk_bytes.saturating_sub(old.size_bytes);
                }
                guard.tick += 1;
                let now = guard.tick;

                let entry = DiskEntry {
                    key: key.clone(),
                    relative_path: rel_jpg,
                    icc_relative_path: icc_rel,
                    size_bytes,
                    width: image.width,
                    height: image.height,
                    original_width: image.original_width,
                    original_height: image.original_height,
                    exif_orientation: image.exif_orientation,
                    used_embedded_preview: image.used_embedded_preview,
                    last_access_tick: now,
                };
                guard.disk_bytes += entry.size_bytes;
                guard.disk.insert(storage_key.clone(), entry);

                evict_disk_locked(&mut guard, dir, &mut evicted_files);

                if guard.disk.contains_key(&storage_key) {
                    final_disk_path = Some(full_jpg);
                }

                persist_snapshot = Some(snapshot_disk_index(&guard));
            }
        }

        for path in evicted_files {
            let _ = std::fs::remove_file(path);
        }

        if let (Some(dir), Some(snapshot)) = (&self.cache_dir, persist_snapshot) {
            let _ = atomic_write_json(&dir.join("cache_index.json"), &snapshot);
        }

        Ok(CachedImageInfo {
            content_hash: key.content_hash,
            tier: key.tier,
            disk_path: final_disk_path,
            width: image.width,
            height: image.height,
            original_width: image.original_width,
            original_height: image.original_height,
            exif_orientation: image.exif_orientation,
            from_memory_cache: false,
            from_disk_cache: false,
            used_embedded_preview: image.used_embedded_preview,
        })
    }

    /// Enforces current memory and disk byte budgets via LRU eviction.
    pub fn enforce_budgets(&self) -> Result<(), CoreError> {
        let mut evicted_files = Vec::new();
        let mut persist_snapshot = None;

        {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            evict_memory_locked(&mut guard);
            if let Some(dir) = &self.cache_dir {
                evict_disk_locked(&mut guard, dir, &mut evicted_files);
                persist_snapshot = Some(snapshot_disk_index(&guard));
            }
        }

        for path in evicted_files {
            let _ = std::fs::remove_file(path);
        }
        if let (Some(dir), Some(snapshot)) = (&self.cache_dir, persist_snapshot) {
            if !snapshot.entries.is_empty() || dir.join("cache_index.json").is_file() {
                let _ = atomic_write_json(&dir.join("cache_index.json"), &snapshot);
            }
        }

        Ok(())
    }

    /// Clears all in-memory cached pixel buffers while keeping disk cache intact.
    pub fn clear_memory(&self) {
        let mut guard = self.inner.lock().expect("image cache mutex poisoned");
        guard.memory.clear();
        guard.memory_bytes = 0;
    }

    /// Clears both in-memory and on-disk cached renditions.
    pub fn clear_all(&self) -> Result<(), CoreError> {
        let mut files_to_remove = Vec::new();
        {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            guard.memory.clear();
            guard.memory_bytes = 0;
            if let Some(dir) = &self.cache_dir {
                for entry in guard.disk.values() {
                    files_to_remove.push(dir.join(&entry.relative_path));
                    if let Some(icc) = &entry.icc_relative_path {
                        files_to_remove.push(dir.join(icc));
                    }
                }
            }
            guard.disk.clear();
            guard.disk_bytes = 0;
        }

        for path in files_to_remove {
            let _ = std::fs::remove_file(path);
        }
        if let Some(dir) = &self.cache_dir {
            let empty = PersistedDiskIndex {
                version: CACHE_INDEX_VERSION,
                next_tick: 1,
                entries: Vec::new(),
            };
            let _ = atomic_write_json(&dir.join("cache_index.json"), &empty);
        }
        Ok(())
    }

    /// Removes all cached tiers (memory + disk) associated with a specific `content_hash`.
    pub fn invalidate_content_hash(&self, content_hash: &str) -> Result<(), CoreError> {
        let token = sanitize_cache_token(content_hash);
        let mut files_to_remove = Vec::new();
        let mut persist_snapshot = None;

        {
            let mut guard = self.inner.lock().expect("image cache mutex poisoned");
            let mut removed_mem_bytes = 0u64;
            guard.memory.retain(|k, entry| {
                if k.content_hash == token {
                    removed_mem_bytes += entry.bytes;
                    false
                } else {
                    true
                }
            });
            guard.memory_bytes = guard.memory_bytes.saturating_sub(removed_mem_bytes);

            if let Some(dir) = &self.cache_dir {
                let mut removed_any = false;
                let mut removed_disk_bytes = 0u64;
                guard.disk.retain(|_, entry| {
                    if entry.key.content_hash == token {
                        removed_disk_bytes += entry.size_bytes;
                        files_to_remove.push(dir.join(&entry.relative_path));
                        if let Some(icc) = &entry.icc_relative_path {
                            files_to_remove.push(dir.join(icc));
                        }
                        removed_any = true;
                        false
                    } else {
                        true
                    }
                });
                guard.disk_bytes = guard.disk_bytes.saturating_sub(removed_disk_bytes);
                if removed_any {
                    persist_snapshot = Some(snapshot_disk_index(&guard));
                }
            }
        }

        for path in files_to_remove {
            let _ = std::fs::remove_file(path);
        }
        if let (Some(dir), Some(snapshot)) = (&self.cache_dir, persist_snapshot) {
            let _ = atomic_write_json(&dir.join("cache_index.json"), &snapshot);
        }
        Ok(())
    }

    fn remove_disk_entry(&self, key: &CacheKey) {
        let mut guard = self.inner.lock().expect("image cache mutex poisoned");
        let storage_key = key.storage_key();
        if let Some(old) = guard.disk.remove(&storage_key) {
            guard.disk_bytes = guard.disk_bytes.saturating_sub(old.size_bytes);
        }
    }
}

fn insert_memory_locked(guard: &mut CacheInner, key: CacheKey, image: Arc<DecodedImage>) {
    let bytes = image.memory_bytes() as u64;
    if let Some(old) = guard.memory.remove(&key) {
        guard.memory_bytes = guard.memory_bytes.saturating_sub(old.bytes);
    }

    if bytes == 0 || bytes > guard.config.memory_budget_bytes {
        evict_memory_locked(guard);
        return;
    }

    guard.tick += 1;
    let now = guard.tick;
    guard.memory_bytes += bytes;
    guard.memory.insert(
        key,
        MemoryEntry {
            image,
            bytes,
            last_access_tick: now,
        },
    );
    evict_memory_locked(guard);
}

fn evict_memory_locked(guard: &mut CacheInner) {
    while guard.memory_bytes > guard.config.memory_budget_bytes {
        let Some(oldest_key) = guard
            .memory
            .iter()
            .min_by_key(|(_, entry)| entry.last_access_tick)
            .map(|(k, _)| k.clone())
        else {
            guard.memory_bytes = 0;
            break;
        };
        if let Some(removed) = guard.memory.remove(&oldest_key) {
            guard.memory_bytes = guard.memory_bytes.saturating_sub(removed.bytes);
            guard.memory_evictions += 1;
        }
    }
}

fn evict_disk_locked(guard: &mut CacheInner, dir: &Path, evicted_files: &mut Vec<PathBuf>) {
    while guard.disk_bytes > guard.config.disk_budget_bytes {
        let Some(oldest_key) = guard
            .disk
            .iter()
            .min_by_key(|(_, entry)| entry.last_access_tick)
            .map(|(k, _)| k.clone())
        else {
            guard.disk_bytes = 0;
            break;
        };
        if let Some(removed) = guard.disk.remove(&oldest_key) {
            guard.disk_bytes = guard.disk_bytes.saturating_sub(removed.size_bytes);
            guard.disk_evictions += 1;
            evicted_files.push(dir.join(&removed.relative_path));
            if let Some(icc) = removed.icc_relative_path {
                evicted_files.push(dir.join(icc));
            }
        }
    }
}

fn snapshot_disk_index(guard: &CacheInner) -> PersistedDiskIndex {
    PersistedDiskIndex {
        version: CACHE_INDEX_VERSION,
        next_tick: guard.tick,
        entries: guard.disk.values().cloned().collect(),
    }
}

fn sanitize_cache_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "unnamed".to_string()
    } else {
        cleaned
    }
}

fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<(), CoreError> {
    let parent = path
        .parent()
        .ok_or_else(|| CoreError::InvalidArgument(format!("invalid path: {}", path.display())))?;
    std::fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("cache.bin");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::from(err));
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::from(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_image(w: u32, h: u32, r: u8) -> Arc<DecodedImage> {
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for px in pixels.chunks_exact_mut(4) {
            px[0] = r;
            px[1] = 128;
            px[2] = 64;
            px[3] = 255;
        }
        Arc::new(DecodedImage {
            width: w,
            height: h,
            pixel_format: PixelFormat::Rgba8,
            pixels,
            original_width: w * 2,
            original_height: h * 2,
            exif_orientation: 1,
            icc_profile: None,
            used_embedded_preview: false,
        })
    }

    #[test]
    fn memory_and_disk_lru_eviction_respects_budgets() {
        let dir = std::env::temp_dir().join(format!("photo-cache-lru-{}", uuid::Uuid::new_v4()));
        let img = synthetic_image(64, 64, 200);
        let one_mem = img.memory_bytes() as u64; // 16384 bytes

        // Memory budget fits 2 images; disk budget fits ~2 small JPEGs (~2.5 KB).
        let config = CacheConfig {
            memory_budget_bytes: one_mem * 2,
            disk_budget_bytes: 3_000,
            ..CacheConfig::default()
        };
        let cache = ImageCache::new(Some(dir.clone()), config).unwrap();

        let k1 = cache.key_for("hash001", ImageTier::Thumbnail);
        let k2 = cache.key_for("hash002", ImageTier::Thumbnail);
        let k3 = cache.key_for("hash003", ImageTier::Thumbnail);

        cache.put(k1.clone(), synthetic_image(64, 64, 50)).unwrap();
        cache.put(k2.clone(), synthetic_image(64, 64, 150)).unwrap();
        // Touch k1 so k2 becomes least-recently-used.
        assert!(cache.get_memory(&k1).is_some());
        cache.put(k3.clone(), synthetic_image(64, 64, 250)).unwrap();

        let stats = cache.stats();
        assert!(stats.memory_bytes <= stats.memory_budget_bytes);
        assert!(stats.disk_bytes <= stats.disk_budget_bytes);
        assert!(stats.memory_evictions >= 1);
        assert!(cache.get_memory(&k2).is_none());
        assert!(cache.get_memory(&k1).is_some());
        assert!(cache.get_memory(&k3).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_cache_persists_and_reloads_across_restarts() {
        let dir = std::env::temp_dir().join(format!("photo-cache-persist-{}", uuid::Uuid::new_v4()));
        let key = CacheKey::new("abc123", ImageTier::Thumbnail, 320);

        {
            let cache = ImageCache::new(Some(dir.clone()), CacheConfig::default()).unwrap();
            let mut img = (*synthetic_image(120, 80, 180)).clone();
            img.icc_profile = Some(b"MOCK_ICC_PROFILE_BYTES".to_vec());
            let info = cache.put(key.clone(), Arc::new(img)).unwrap();
            assert!(info.disk_path.as_ref().is_some_and(|p| p.is_file()));
        }

        // Reopen cache from disk with empty memory tier.
        let reopened = ImageCache::new(Some(dir.clone()), CacheConfig::default()).unwrap();
        assert_eq!(reopened.stats().memory_entries, 0);
        assert_eq!(reopened.stats().disk_entries, 1);

        let (loaded, info) = reopened
            .get_or_load(&key, PixelFormat::Rgba8)
            .unwrap()
            .expect("should hit disk cache");
        assert!(info.from_disk_cache);
        assert!(!info.from_memory_cache);
        assert_eq!((loaded.width, loaded.height), (120, 80));
        assert_eq!((loaded.original_width, loaded.original_height), (240, 160));
        assert_eq!(
            loaded.icc_profile.as_deref(),
            Some(b"MOCK_ICC_PROFILE_BYTES".as_slice())
        );

        // Subsequent lookup should hit L1 memory cache.
        let (_, info2) = reopened
            .get_or_load(&key, PixelFormat::Rgba8)
            .unwrap()
            .expect("should hit memory cache");
        assert!(info2.from_memory_cache);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
