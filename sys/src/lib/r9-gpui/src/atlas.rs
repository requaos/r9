//! CPU-side glyph and icon atlas with shelf packing.
//!
//! The renderer uploads the returned tiles into the `#G` atlas textures;
//! the atlas itself is pure safe Rust so the fallback path can still use
//! tile metadata.

use std::collections::HashMap;
use std::fmt;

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
    /// The shelf allocator ran out of room.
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

/// Cumulative atlas placement, exhaustion, and reset counters.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AtlasStats {
    pub inserts: u64,
    pub updates: u64,
    pub exhausted: u64,
    pub clears: u64,
    pub mono_clears: u64,
    pub poly_clears: u64,
}

struct Plane {
    width: u32,
    height: u32,
    image: u64,
    pixels: Vec<u8>,
    cursor_x: u32,
    cursor_y: u32,
    row_height: u32,
}

impl Plane {
    fn new(width: u32, height: u32, image: u64, bpp: usize) -> Self {
        Self {
            width,
            height,
            image,
            pixels: vec![0; width as usize * height as usize * bpp],
            cursor_x: 0,
            cursor_y: 0,
            row_height: 0,
        }
    }

    fn allocate(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if width > self.width || height > self.height {
            return None;
        }
        if self.cursor_x + width > self.width {
            self.cursor_x = 0;
            self.cursor_y = self.cursor_y.saturating_add(self.row_height);
            self.row_height = 0;
        }
        if self.cursor_y + height > self.height {
            return None;
        }
        let position = (self.cursor_x, self.cursor_y);
        self.cursor_x += width;
        self.row_height = self.row_height.max(height);
        Some(position)
    }
}

/// A 1-pixel padded shelf-packed atlas.
pub struct GlyphAtlas {
    mono: Plane,
    poly: Plane,
    tiles: HashMap<GlyphKey, AtlasTile>,
    pending: Vec<AtlasUpload>,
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
            stats: AtlasStats::default(),
        }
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

    pub fn tile(&self, key: &GlyphKey) -> Option<AtlasTile> {
        self.tiles.get(key).copied()
    }

    /// Place a rasterized tile and queue its upload.  Existing keys are
    /// stable, so a shaped line never moves under the renderer.
    pub fn insert(
        &mut self,
        key: GlyphKey,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<AtlasTile, AtlasError> {
        if let Some(tile) = self.tiles.get(&key) {
            return Ok(*tile);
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
        let position = {
            let plane = match key.kind {
                AtlasKind::Monochrome => &mut self.mono,
                AtlasKind::Polychrome => &mut self.poly,
            };
            plane.allocate(padded_width, padded_height)
        };
        let Some((x, y)) = position else {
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
            let destination = (tile_y as usize + row) * stride + tile_x as usize * bpp;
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
        self.tiles.insert(key, tile);
        self.stats.inserts += 1;
        Ok(tile)
    }

    /// Overwrite an existing tile's pixels in-place and queue its upload.
    pub fn update(&mut self, key: GlyphKey, pixels: &[u8]) -> Result<AtlasTile, AtlasError> {
        let tile = *self.tiles.get(&key).ok_or(AtlasError::EmptyTile)?;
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
        for row in 0..tile.rect.height as usize {
            let source = row * tile.rect.width as usize * bpp;
            let destination =
                (tile.rect.y as usize + row) * stride + tile.rect.x as usize * bpp;
            plane.pixels[destination..destination + tile.rect.width as usize * bpp]
                .copy_from_slice(&pixels[source..source + tile.rect.width as usize * bpp]);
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
        let tile = *self.tiles.get(&key).ok_or(AtlasError::EmptyTile)?;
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
        for row in 0..height as usize {
            let source = row * width as usize * bpp;
            let destination = (dst_y as usize + row) * stride + dst_x;
            plane.pixels[destination..destination + width as usize * bpp]
                .copy_from_slice(&pixels[source..source + width as usize * bpp]);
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
    /// surfaces resize or the shelf fills up).
    pub fn clear_plane(&mut self, kind: AtlasKind) {
        {
            let plane = match kind {
                AtlasKind::Monochrome => &mut self.mono,
                AtlasKind::Polychrome => &mut self.poly,
            };
            plane.cursor_x = 0;
            plane.cursor_y = 0;
            plane.row_height = 0;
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
}
