//! The device-global image store (H8c-1).  Every non-screen image body
//! lives in one `ds::slab::chunked` slab; a client maps its own ids to
//! [`ImageHandle`]s (Harvey's `DImage` → `Memimage` split, devdraw.c 123).
//!
//! A handle carries the store serial taken at allocation.  Serials are
//! never reused, so a stale handle cannot reach a slot that was freed and
//! filled again.  An entry counts its references (Harvey `DImage.ref`); it
//! is dropped with the last one.

use ds::slab::chunked::ChunkedSlab;

use super::Image;

/// Slots per heap chunk: about 7 KiB of entries, grown one chunk at a time.
const CHUNK: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageHandle {
    idx: u32,
    serial: u64,
}

struct Entry {
    serial: u64,
    refs: u32,
    image: Image,
}

pub struct ImageStore {
    slots: ChunkedSlab<Entry, CHUNK>,
    next_serial: u64,
}

impl ImageStore {
    pub const fn new() -> Self {
        Self { slots: ChunkedSlab::new(), next_serial: 1 }
    }

    /// The live entries.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Install `image` with one reference at the lowest free slot; `None`
    /// once the index space is spent.
    pub fn insert(&mut self, image: Image) -> Option<ImageHandle> {
        let idx = self.slots.lowest_free();
        let key = u32::try_from(idx).ok().filter(|&k| k != u32::MAX)?;
        self.slots.grow_to_cover(idx);
        let serial = self.next_serial;
        self.next_serial += 1;
        self.slots.replace(idx, Entry { serial, refs: 1, image }).ok()?;
        Some(ImageHandle { idx: key, serial })
    }

    fn entry(&self, h: ImageHandle) -> Option<&Entry> {
        self.slots.get(h.idx as usize).filter(|e| e.serial == h.serial)
    }

    pub fn get(&self, h: ImageHandle) -> Option<&Image> {
        self.entry(h).map(|e| &e.image)
    }

    pub fn get_mut(&mut self, h: ImageHandle) -> Option<&mut Image> {
        self.slots.get_mut(h.idx as usize).filter(|e| e.serial == h.serial).map(|e| &mut e.image)
    }

    /// Drop one reference; the image is handed back when it was the last.
    pub fn release(&mut self, h: ImageHandle) -> Option<Image> {
        let entry = self.slots.get_mut(h.idx as usize).filter(|e| e.serial == h.serial)?;
        entry.refs -= 1;
        if entry.refs != 0 {
            return None;
        }
        self.slots.take(h.idx as usize).map(|e| e.image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devdraw::{CHAN_RGBA32, PixelFormat, Point, Rect};

    fn image(id: u32) -> Image {
        let rect = Rect::from_coords(0, 0, 1, 1);
        Image {
            id,
            rect,
            clipr: rect,
            repl: false,
            origin: Point::new(0, 0),
            chan: CHAN_RGBA32,
            format: PixelFormat::RGBA32,
            gpu_res_id: None,
            pixels: alloc::vec![0],
        }
    }

    #[test]
    fn lowest_free_slot_is_reused_but_a_stale_handle_misses() {
        let mut store = ImageStore::new();
        let a = store.insert(image(1)).expect("a");
        let b = store.insert(image(2)).expect("b");
        assert_eq!((a.idx, b.idx), (0, 1));
        assert_eq!(store.release(a).map(|i| i.id), Some(1));
        let c = store.insert(image(3)).expect("c");
        assert_eq!(c.idx, 0, "lowest free");
        assert!(store.get(a).is_none() && store.get_mut(a).is_none(), "stale serial");
        assert!(store.release(a).is_none());
        assert_eq!(store.get(c).map(|i| i.id), Some(3));
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn growth_past_one_chunk_keeps_every_entry() {
        let mut store = ImageStore::new();
        let handles: alloc::vec::Vec<_> =
            (0..3 * CHUNK as u32).map(|i| store.insert(image(i)).expect("insert")).collect();
        for (i, h) in handles.iter().enumerate() {
            assert_eq!(store.get(*h).map(|img| img.id), Some(i as u32));
        }
        for h in handles {
            assert!(store.release(h).is_some());
        }
        assert_eq!(store.len(), 0);
    }
}
