//! Dirty-rectangle coalescing for the Android presenter.

#![forbid(unsafe_code)]

use crate::devdraw_srv::Rect;

/// A bounded set of non-overlapping dirty rectangles.
#[derive(Clone, Debug)]
pub struct DirtyRects {
    rects: Vec<Rect>,
    max: usize,
}

impl DirtyRects {
    /// A coalescer holding at most `max` rectangles before merging them.
    pub fn new(max: usize) -> Self {
        Self { rects: Vec::new(), max: max.max(1) }
    }

    /// Add one rectangle, merging it with every rectangle it touches.
    pub fn add(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        let mut merged = rect;
        let mut index = 0;
        while index < self.rects.len() {
            if touches(self.rects[index], merged) {
                merged = self.rects.remove(index).union(merged);
                index = 0;
            } else {
                index += 1;
            }
        }
        self.rects.push(merged);
        if self.rects.len() > self.max {
            let mut all = self.rects[0];
            for r in &self.rects[1..] {
                all = all.union(*r);
            }
            self.rects.clear();
            self.rects.push(all);
        }
    }

    /// Take the pending rectangles.
    pub fn take(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.rects)
    }

    /// The pending count.
    pub fn len(&self) -> usize {
        self.rects.len()
    }

    /// Whether nothing is pending.
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }
}

fn touches(a: Rect, b: Rect) -> bool {
    a.intersect(b).is_some()
        || (a.max.x >= b.min.x && b.max.x >= a.min.x && a.max.y >= b.min.y && b.max.y >= a.min.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_and_overlapping_rectangles_merge() {
        let mut dirty = DirtyRects::new(8);
        dirty.add(Rect::from_coords(0, 0, 10, 10));
        dirty.add(Rect::from_coords(10, 0, 20, 10));
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty.take(), vec![Rect::from_coords(0, 0, 20, 10)]);

        dirty.add(Rect::from_coords(0, 0, 5, 5));
        dirty.add(Rect::from_coords(4, 4, 9, 9));
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty.take(), vec![Rect::from_coords(0, 0, 9, 9)]);
    }

    #[test]
    fn disjoint_rectangles_stay_separate_until_the_bound() {
        let mut dirty = DirtyRects::new(2);
        dirty.add(Rect::from_coords(0, 0, 1, 1));
        dirty.add(Rect::from_coords(10, 10, 11, 11));
        assert_eq!(dirty.len(), 2);
        dirty.add(Rect::from_coords(20, 20, 21, 21));
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty.take(), vec![Rect::from_coords(0, 0, 21, 21)]);
        assert!(dirty.is_empty());
    }
}
