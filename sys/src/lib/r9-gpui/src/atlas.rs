//! CPU-side glyph and icon atlas with best-fit rectangle packing and LRU
//! eviction.
//!
//! The renderer uploads the returned tiles into the `#G` atlas textures;
//! the atlas itself is pure safe Rust so the fallback path can still use
//! tile metadata.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

/// Which GPU atlas a tile belongs to.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum AtlasKind {
    /// `R8Unorm`: glyph masks and monochrome icons.
    Monochrome,
    /// `R8G8B8A8Unorm`: colour emoji and images.
    Polychrome,
}

impl AtlasKind {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Monochrome => 1,
            Self::Polychrome => 4,
        }
    }
}

/// A tile's pixel rectangle inside its atlas image.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct AtlasRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl AtlasRect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }
}

/// A placed tile, identified by its GPU image object.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AtlasTile {
    pub kind: AtlasKind,
    pub rect: AtlasRect,
    pub image: u64,
}

/// The cache key for one rasterized glyph or icon.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct GlyphKey {
    pub font_id: u32,
    pub glyph_id: u32,
    pub size_px: u16,
    pub kind: AtlasKind,
}

impl GlyphKey {
    pub const fn new(font_id: u32, glyph_id: u32, size_px: u16, kind: AtlasKind) -> Self {
        Self { font_id, glyph_id, size_px, kind }
    }
}

/// New pixels waiting for the next frame's copy into `#G`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AtlasUpload {
    pub image: u64,
    pub kind: AtlasKind,
    pub rect: AtlasRect,
    pub bytes: Vec<u8>,
}

/// A failed atlas placement.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AtlasError {
    /// The allocator ran out of room.
    Exhausted,
    /// The pixel buffer is not `width * height * bpp`.
    InvalidPixels { expected: usize, actual: usize },
    /// A zero-sized tile was requested.
    EmptyTile,
    /// A sub-tile update extends past the placed tile's rectangle.
    OutOfBounds,
}

impl fmt::Display for AtlasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exhausted => f.write_str("glyph atlas exhausted"),
            Self::InvalidPixels { expected, actual } => {
                write!(f, "atlas tile has {actual} bytes, expected {expected}")
            }
            Self::EmptyTile => f.write_str("atlas tile is empty"),
            Self::OutOfBounds => f.write_str("atlas update region is out of bounds"),
        }
    }
}

impl std::error::Error for AtlasError {}

/// Cumulative atlas placement, exhaustion, eviction, and reset counters.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AtlasStats {
    pub inserts: u64,
    pub updates: u64,
    pub exhausted: u64,
    pub evictions: u64,
    pub clears: u64,
    pub mono_clears: u64,
    pub poly_clears: u64,
}

struct Plane {
    width: u32,
    height: u32,
    image: u64,
    pixels: Vec<u8>,
    free: Vec<AtlasRect>,
}

impl Plane {
    fn new(width: u32, height: u32, image: u64, bpp: usize) -> Self {
        Self {
            width,
            height,
            image,
            pixels: vec![0; width as usize * height as usize * bpp],
            free: vec![AtlasRect::new(0, 0, width, height)],
        }
    }

    fn allocate(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if width == 0 || height == 0 || width > self.width || height > self.height {
            return None;
        }
        let mut best: Option<(usize, u64)> = None;
        for (i, r) in self.free.iter().enumerate() {
            if r.width >= width && r.height >= height {
                let waste = u64::from(r.width) * u64::from(r.height)
                    - u64::from(width) * u64::from(height);
                if best.is_none_or(|(_, best_waste)| waste < best_waste) {
                    best = Some((i, waste));
                }
            }
        }
        let (idx, _) = best?;
        let rect = self.free.swap_remove(idx);
        let right_w = rect.width - width;
        let bottom_h = rect.height - height;
        if right_w > 0 {
            self.free.push(AtlasRect::new(rect.x + width, rect.y, right_w, height));
        }
        if bottom_h > 0 {
            self.free.push(AtlasRect::new(rect.x, rect.y + height, rect.width, bottom_h));
        }
        self.coalesce_free();
        Some((rect.x, rect.y))
    }

    fn release(&mut self, rect: AtlasRect) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        self.free.push(rect);
        self.coalesce_free();
    }

    fn coalesce_free(&mut self) {
        loop {
            let mut merged = false;
            'outer: for i in 0..self.free.len() {
                for j in (i + 1)..self.free.len() {
                    let a = self.free[i];
                    let b = self.free[j];
                    let union = if a.x == b.x
                        && a.width == b.width
                        && (a.y.saturating_add(a.height) == b.y
                            || b.y.saturating_add(b.height) == a.y)
                    {
                        Some(AtlasRect::new(
                            a.x,
                            a.y.min(b.y),
                            a.width,
                            a.height.saturating_add(b.height),
                        ))
                    } else if a.y == b.y
                        && a.height == b.height
                        && (a.x.saturating_add(a.width) == b.x
                            || b.x.saturating_add(b.width) == a.x)
                    {
                        Some(AtlasRect::new(
                            a.x.min(b.x),
                            a.y,
                            a.width.saturating_add(b.width),
                            a.height,
                        ))
                    } else {
                        None
                    };
                    if let Some(union) = union {
                        self.free.swap_remove(j);
                        self.free[i] = union;
                        merged = true;
                        break 'outer;
                    }
                }
            }
            if !merged {
                break;
            }
        }
    }
}

struct AtlasEntry {
    tile: AtlasTile,
    last_used: Cell<u64>,
}

fn rects_intersect(a: AtlasRect, b: AtlasRect) -> bool {
    u64::from(a.x) < u64::from(b.x) + u64::from(b.width)
        && u64::from(b.x) < u64::from(a.x) + u64::from(a.width)
        && u64::from(a.y) < u64::from(b.y) + u64::from(b.height)
        && u64::from(b.y) < u64::from(a.y) + u64::from(a.height)
}

fn key_order(a: &GlyphKey, b: &GlyphKey) -> std::cmp::Ordering {
    (a.font_id, a.glyph_id, a.size_px).cmp(&(b.font_id, b.glyph_id, b.size_px))
}

/// The single atlas handle shared by a text painter and its scene presenter.
///
/// Production code constructs one handle per presenter/window producer and
/// passes clones to both the renderer and [`crate::text::TextPainter`], so
/// glyphs are rasterized into the exact atlas image the presenter uploads.
pub type SharedGlyphAtlas = Rc<RefCell<GlyphAtlas>>;

/// A 1-pixel padded rectangle-packed atlas with LRU eviction.
pub struct GlyphAtlas {
    mono: Plane,
    poly: Plane,
    tiles: HashMap<GlyphKey, AtlasEntry>,
    pending: Vec<AtlasUpload>,
    epoch: Cell<u64>,
    stats: AtlasStats,
}

impl GlyphAtlas {
    pub const DEFAULT_DIM: u32 = 2048;

    pub fn new(mono_image: u64, poly_image: u64) -> Self {
        Self::with_size(mono_image, poly_image, Self::DEFAULT_DIM, Self::DEFAULT_DIM)
    }

    pub fn with_size(mono_image: u64, poly_image: u64, width: u32, height: u32) -> Self {
        Self {
            mono: Plane::new(width, height, mono_image, 1),
            poly: Plane::new(width, height, poly_image, 4),
            tiles: HashMap::new(),
            pending: Vec::new(),
            epoch: Cell::new(0),
            stats: AtlasStats::default(),
        }
    }

    pub fn shared(mono_image: u64, poly_image: u64) -> SharedGlyphAtlas {
        Rc::new(RefCell::new(Self::new(mono_image, poly_image)))
    }

    pub fn shared_with_size(
        mono_image: u64,
        poly_image: u64,
        width: u32,
        height: u32,
    ) -> SharedGlyphAtlas {
        Rc::new(RefCell::new(Self::with_size(mono_image, poly_image, width, height)))
    }

    pub fn stats(&self) -> AtlasStats {
        self.stats
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn dimensions(&self, kind: AtlasKind) -> (u32, u32) {
        let plane = match kind {
            AtlasKind::Monochrome => &self.mono,
            AtlasKind::Polychrome => &self.poly,
        };
        (plane.width, plane.height)
    }

    pub fn contains(&self, key: &GlyphKey) -> bool {
        self.tiles.contains_key(key)
    }

    fn next_epoch(&self) -> u64 {
        let next = self.epoch.get().wrapping_add(1).max(1);
        self.epoch.set(next);
        next
    }

    fn touch_entry(&self, entry: &AtlasEntry) {
        entry.last_used.set(self.next_epoch());
    }

    pub fn tile(&self, key: &GlyphKey) -> Option<AtlasTile> {
        let entry = self.tiles.get(key)?;
        self.touch_entry(entry);
        Some(entry.tile)
    }

    /// Place a rasterized tile and queue its upload. Existing keys are
    /// stable, so a shaped line never moves under the renderer. Exhaustion
    /// does not evict; use [`insert_with_evict`](Self::insert_with_evict)
    /// when LRU replacement is acceptable.
    pub fn insert(
        &mut self,
        key: GlyphKey,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<AtlasTile, AtlasError> {
        self.insert_inner(key, width, height, pixels, &[], false)
    }

    /// Place a tile, evicting least-recently-used entries of the same kind
    /// that are not named in `protect` when the plane is full.
    pub fn insert_with_evict(
        &mut self,
        key: GlyphKey,
        width: u32,
        height: u32,
        pixels: &[u8],
        protect: &[GlyphKey],
    ) -> Result<AtlasTile, AtlasError> {
        self.insert_inner(key, width, height, pixels, protect, true)
    }

    fn insert_inner(
        &mut self,
        key: GlyphKey,
        width: u32,
        height: u32,
        pixels: &[u8],
        protect: &[GlyphKey],
        allow_evict: bool,
    ) -> Result<AtlasTile, AtlasError> {
        if let Some(entry) = self.tiles.get(&key) {
            let tile = entry.tile;
            self.touch_entry(entry);
            return Ok(tile);
        }
        if width == 0 || height == 0 {
            return Err(AtlasError::EmptyTile);
        }
        let bpp = key.kind.bytes_per_pixel();
        let expected = width as usize * height as usize * bpp;
        if pixels.len() != expected {
            return Err(AtlasError::InvalidPixels { expected, actual: pixels.len() });
        }
        let Some(padded_width) = width.checked_add(2) else {
            self.stats.exhausted += 1;
            return Err(AtlasError::Exhausted);
        };
        let Some(padded_height) = height.checked_add(2) else {
            self.stats.exhausted += 1;
            return Err(AtlasError::Exhausted);
        };
        loop {
            let position = {
                let plane = match key.kind {
                    AtlasKind::Monochrome => &mut self.mono,
                    AtlasKind::Polychrome => &mut self.poly,
                };
                plane.allocate(padded_width, padded_height)
            };
            let Some((x, y)) = position else {
                if allow_evict {
                    if let Some(victim) = self.oldest_evictable(key.kind, protect, Some(&key)) {
                        self.remove_internal(&victim, true);
                        continue;
                    }
                }
                self.stats.exhausted += 1;
                return Err(AtlasError::Exhausted);
            };
            let tile_x = x + 1;
            let tile_y = y + 1;
            let plane = match key.kind {
                AtlasKind::Monochrome => &mut self.mono,
                AtlasKind::Polychrome => &mut self.poly,
            };
            let stride = plane.width as usize * bpp;
            for row in 0..height as usize {
                let source = row * width as usize * bpp;
                let destination =
                    (tile_y as usize + row) * stride + tile_x as usize * bpp;
                plane.pixels[destination..destination + width as usize * bpp]
                    .copy_from_slice(&pixels[source..source + width as usize * bpp]);
            }
            let tile = AtlasTile {
                kind: key.kind,
                rect: AtlasRect::new(tile_x, tile_y, width, height),
                image: plane.image,
            };
            self.pending.push(AtlasUpload {
                image: plane.image,
                kind: key.kind,
                rect: tile.rect,
                bytes: pixels.to_vec(),
            });
            let epoch = self.next_epoch();
            self.tiles.insert(key, AtlasEntry { tile, last_used: Cell::new(epoch) });
            self.stats.inserts += 1;
            return Ok(tile);
        }
    }

    fn oldest_evictable(
        &self,
        kind: AtlasKind,
        protect: &[GlyphKey],
        exclude: Option<&GlyphKey>,
    ) -> Option<GlyphKey> {
        let mut best: Option<(u64, GlyphKey)> = None;
        for (key, entry) in &self.tiles {
            if key.kind != kind || protect.contains(key) || exclude == Some(key) {
                continue;
            }
            let used = entry.last_used.get();
            let better = match &best {
                None => true,
                Some((best_used, best_key)) => {
                    used < *best_used || (used == *best_used && key_order(key, best_key).is_lt())
                }
            };
            if better {
                best = Some((used, *key));
            }
        }
        best.map(|(_, key)| key)
    }

    fn remove_internal(&mut self, key: &GlyphKey, count_eviction: bool) -> bool {
        let Some(entry) = self.tiles.remove(key) else { return false };
        let tile = entry.tile;
        let padded = AtlasRect::new(
            tile.rect.x.saturating_sub(1),
            tile.rect.y.saturating_sub(1),
            tile.rect.width.saturating_add(2),
            tile.rect.height.saturating_add(2),
        );
        let plane = match tile.kind {
            AtlasKind::Monochrome => &mut self.mono,
            AtlasKind::Polychrome => &mut self.poly,
        };
        plane.release(padded);
        self.pending.retain(|upload| {
            !(upload.kind == tile.kind && rects_intersect(upload.rect, tile.rect))
        });
        if count_eviction {
            self.stats.evictions += 1;
        }
        true
    }

    /// Remove one tile, releasing its cell and dropping queued uploads for it.
    pub fn remove(&mut self, key: &GlyphKey) -> bool {
        self.remove_internal(key, true)
    }

    /// Remove one tile without counting it as an LRU eviction (e.g. cleanup
    /// after a failed multi-tile placement or a superseded geometry).
    pub fn discard(&mut self, key: &GlyphKey) -> bool {
        self.remove_internal(key, false)
    }

    /// Evict up to `max_count` least-recently-used tiles of `kind`, skipping
    /// keys in `protect`. Returns the number of tiles evicted.
    pub fn evict_lru(
        &mut self,
        kind: AtlasKind,
        max_count: usize,
        protect: &[GlyphKey],
    ) -> usize {
        let mut evicted = 0usize;
        while evicted < max_count {
            let Some(victim) = self.oldest_evictable(kind, protect, None) else { break };
            if !self.remove_internal(&victim, true) {
                break;
            }
            evicted += 1;
        }
        evicted
    }

    /// Overwrite an existing tile's pixels in-place and queue its upload.
    pub fn update(&mut self, key: GlyphKey, pixels: &[u8]) -> Result<AtlasTile, AtlasError> {
        let entry = self.tiles.get(&key).ok_or(AtlasError::EmptyTile)?;
        let tile = entry.tile;
        self.touch_entry(entry);
        let bpp = key.kind.bytes_per_pixel();
        let expected = tile.rect.width as usize * tile.rect.height as usize * bpp;
        if pixels.len() != expected {
            return Err(AtlasError::InvalidPixels { expected, actual: pixels.len() });
        }
        let plane = match key.kind {
            AtlasKind::Monochrome => &mut self.mono,
            AtlasKind::Polychrome => &mut self.poly,
        };
        let stride = plane.width as usize * bpp;
        let row_bytes = tile.rect.width as usize * bpp;
        let mut changed = false;
        for row in 0..tile.rect.height as usize {
            let source = row * row_bytes;
            let destination =
                (tile.rect.y as usize + row) * stride + tile.rect.x as usize * bpp;
            if plane.pixels[destination..destination + row_bytes] != pixels[source..source + row_bytes] {
                changed = true;
                break;
            }
        }
        if !changed {
            return Ok(tile);
        }
        for row in 0..tile.rect.height as usize {
            let source = row * row_bytes;
            let destination =
                (tile.rect.y as usize + row) * stride + tile.rect.x as usize * bpp;
            plane.pixels[destination..destination + row_bytes]
                .copy_from_slice(&pixels[source..source + row_bytes]);
        }
        self.pending.push(AtlasUpload {
            image: plane.image,
            kind: key.kind,
            rect: tile.rect,
            bytes: pixels.to_vec(),
        });
        self.stats.updates += 1;
        Ok(tile)
    }

    /// Overwrite a sub-rectangle of an existing tile and queue only that
    /// region's upload. Coordinates are relative to the tile's top-left.
    pub fn update_region(
        &mut self,
        key: GlyphKey,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<AtlasTile, AtlasError> {
        let entry = self.tiles.get(&key).ok_or(AtlasError::EmptyTile)?;
        let tile = entry.tile;
        self.touch_entry(entry);
        if width == 0 || height == 0 {
            return Err(AtlasError::EmptyTile);
        }
        if x > tile.rect.width
            || y > tile.rect.height
            || width > tile.rect.width - x
            || height > tile.rect.height - y
        {
            return Err(AtlasError::OutOfBounds);
        }
        let bpp = key.kind.bytes_per_pixel();
        let expected = width as usize * height as usize * bpp;
        if pixels.len() != expected {
            return Err(AtlasError::InvalidPixels { expected, actual: pixels.len() });
        }
        let plane = match key.kind {
            AtlasKind::Monochrome => &mut self.mono,
            AtlasKind::Polychrome => &mut self.poly,
        };
        let stride = plane.width as usize * bpp;
        let dst_x = (tile.rect.x + x) as usize * bpp;
        let dst_y = tile.rect.y + y;
        let row_bytes = width as usize * bpp;
        let mut changed = false;
        for row in 0..height as usize {
            let source = row * row_bytes;
            let destination = (dst_y as usize + row) * stride + dst_x;
            if plane.pixels[destination..destination + row_bytes] != pixels[source..source + row_bytes] {
                changed = true;
                break;
            }
        }
        if !changed {
            return Ok(tile);
        }
        for row in 0..height as usize {
            let source = row * row_bytes;
            let destination = (dst_y as usize + row) * stride + dst_x;
            plane.pixels[destination..destination + row_bytes]
                .copy_from_slice(&pixels[source..source + row_bytes]);
        }
        let upload_rect = AtlasRect::new(tile.rect.x + x, tile.rect.y + y, width, height);
        self.pending.push(AtlasUpload {
            image: plane.image,
            kind: key.kind,
            rect: upload_rect,
            bytes: pixels.to_vec(),
        });
        self.stats.updates += 1;
        Ok(tile)
    }

    /// Reset one atlas plane and drop its cached keys (used when dynamic
    /// surfaces resize or the allocator truly cannot satisfy a request).
    pub fn clear_plane(&mut self, kind: AtlasKind) {
        {
            let plane = match kind {
                AtlasKind::Monochrome => &mut self.mono,
                AtlasKind::Polychrome => &mut self.poly,
            };
            plane.free.clear();
            plane.free.push(AtlasRect::new(0, 0, plane.width, plane.height));
            plane.pixels.fill(0);
        }
        self.tiles.retain(|k, _| k.kind != kind);
        self.pending.retain(|u| u.kind != kind);
        self.stats.clears += 1;
        match kind {
            AtlasKind::Monochrome => self.stats.mono_clears += 1,
            AtlasKind::Polychrome => self.stats.poly_clears += 1,
        }
    }

    pub fn take_uploads(&mut self) -> Vec<AtlasUpload> {
        std::mem::take(&mut self.pending)
    }

    /// Pending uploads without draining them. Prepaint uses this to track
    /// atlas bookkeeping while presenters remain the upload consumer.
    pub fn pending_uploads(&self) -> &[AtlasUpload] {
        &self.pending
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_region_queues_only_the_damaged_subrect() {
        let mut atlas = GlyphAtlas::with_size(1, 2, 32, 32);
        let key = GlyphKey::new(1, 7, 12, AtlasKind::Polychrome);
        let full = vec![0x10; 8 * 8 * 4];
        let tile = atlas.insert(key, 8, 8, &full).expect("tile");
        let _ = atlas.take_uploads();
        let patch = vec![0x99; 3 * 2 * 4];
        let same = atlas.update_region(key, 2, 3, 3, 2, &patch).expect("region");
        assert_eq!(same, tile);
        let uploads = atlas.take_uploads();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].rect, AtlasRect::new(tile.rect.x + 2, tile.rect.y + 3, 3, 2));
        assert_eq!(uploads[0].bytes, patch);
        let bpp = 4usize;
        let stride = 32 * bpp;
        for row in 0..2 {
            let at = (tile.rect.y as usize + 3 + row) * stride + (tile.rect.x as usize + 2) * bpp;
            assert_eq!(&atlas.poly.pixels[at..at + 3 * bpp], &patch[row * 3 * bpp..(row + 1) * 3 * bpp]);
        }
        assert_eq!(
            atlas.update_region(key, 7, 7, 2, 1, &[0; 8]),
            Err(AtlasError::OutOfBounds)
        );
        assert!(matches!(
            atlas.update_region(key, 0, 0, 2, 2, &[0; 3]),
            Err(AtlasError::InvalidPixels { .. })
        ));
    }

    fn fill_plane(atlas: &mut GlyphAtlas, kind: AtlasKind, count: u32, size: u32) {
        let bpp = kind.bytes_per_pixel();
        let pixels = vec![0xABu8; (size * size * bpp as u32) as usize];
        for i in 0..count {
            atlas
                .insert(
                    GlyphKey::new(1, i, 8, kind),
                    size,
                    size,
                    &pixels,
                )
                .expect("tile fits");
        }
    }

    #[test]
    fn lru_eviction_reclaims_space_without_clearing_the_plane() {
        let mut atlas = GlyphAtlas::with_size(1, 2, 64, 64);
        let kind = AtlasKind::Polychrome;
        let bpp = 4usize;
        let pixels = vec![0x7Fu8; (16 * 16 * bpp) as usize];
        // 3x3 cells of 18x18 padded fit in 64x64 (54x54) but not 16 of them.
        for i in 0..9u32 {
            atlas.insert(GlyphKey::new(1, i, 8, kind), 16, 16, &pixels).unwrap();
        }
        let old = GlyphKey::new(1, 0, 8, kind);
        let mid = GlyphKey::new(1, 4, 8, kind);
        // Touch the middle key so the oldest is no longer key 0.
        assert!(atlas.tile(&mid).is_some());
        assert!(atlas.contains(&old));
        let keep = [old, mid];
        let next = GlyphKey::new(1, 100, 8, kind);
        let protect_only_old = [old];
        let _ = protect_only_old;
        // Evict only the oldest non-protected (key 0 is protected here).
        let tile = atlas
            .insert_with_evict(next, 16, 16, &pixels, &keep)
            .expect("evicted older entries make room");
        assert_ne!(tile.rect.width, 0);
        assert!(atlas.contains(&next));
        assert!(atlas.contains(&old), "protected oldest key survives");
        assert!(atlas.contains(&mid), "protected recently touched key survives");
        assert!(atlas.stats().evictions >= 1);
        assert_eq!(atlas.stats().clears, 0);
        let _ = keep;
    }

    #[test]
    fn eviction_cleans_pending_uploads_and_preserves_coalescing() {
        let mut atlas = GlyphAtlas::with_size(1, 2, 32, 32);
        let kind = AtlasKind::Monochrome;
        let a = GlyphKey::new(1, 1, 8, kind);
        let b = GlyphKey::new(1, 2, 8, kind);
        let pa = vec![1u8; 14 * 14];
        let pb = vec![2u8; 14 * 14];
        atlas.insert(a, 14, 14, &pa).unwrap();
        atlas.insert(b, 14, 14, &pb).unwrap();
        assert_eq!(atlas.pending_len(), 2);
        atlas.remove(&a);
        assert!(atlas.pending_len() <= 1);
        assert!(atlas.tile(&b).is_some());
        assert_eq!(atlas.stats().evictions, 1);
        let c = GlyphKey::new(1, 3, 8, kind);
        let pc = vec![3u8; 14 * 14];
        let tile = atlas.insert(c, 14, 14, &pc).expect("freed cell reused");
        assert_eq!(tile.rect.x, 1);
        assert_eq!(tile.rect.y, 1);
    }

    #[test]
    fn fill_plane_helper_compiles() {
        let mut atlas = GlyphAtlas::with_size(1, 2, 64, 64);
        fill_plane(&mut atlas, AtlasKind::Monochrome, 4, 10);
        assert_eq!(atlas.len(), 4);
    }
}
