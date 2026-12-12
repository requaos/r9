//! Plan 9 integer geometry: upper-left origin, half-open rectangles.

use std::ops::{Add, Sub};

/// A point in device coordinates.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// The origin.
pub const ZP: Point = Point { x: 0, y: 0 };

impl Point {
    #[inline(always)]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    #[inline(always)]
    pub const fn add(self, other: Point) -> Self {
        Self { x: self.x + other.x, y: self.y + other.y }
    }

    #[inline(always)]
    pub const fn sub(self, other: Point) -> Self {
        Self { x: self.x - other.x, y: self.y - other.y }
    }

    #[inline]
    pub const fn checked_add(self, other: Point) -> Option<Self> {
        match (self.x.checked_add(other.x), self.y.checked_add(other.y)) {
            (Some(x), Some(y)) => Some(Self { x, y }),
            _ => None,
        }
    }

    #[inline]
    pub const fn checked_sub(self, other: Point) -> Option<Self> {
        match (self.x.checked_sub(other.x), self.y.checked_sub(other.y)) {
            (Some(x), Some(y)) => Some(Self { x, y }),
            _ => None,
        }
    }
}

impl Add for Point {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        self.add(rhs)
    }
}

impl Sub for Point {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        self.sub(rhs)
    }
}

/// An axis-aligned rectangle; `min` is inclusive, `max` is exclusive.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct Rectangle {
    pub min: Point,
    pub max: Point,
}

/// The zero rectangle.
pub const ZR: Rectangle = Rectangle { min: ZP, max: ZP };

/// Plan 9 spelling for [`Rectangle`].
pub type Rect = Rectangle;

impl Rectangle {
    #[inline(always)]
    pub const fn new(min: Point, max: Point) -> Self {
        Self { min, max }
    }

    #[inline(always)]
    pub const fn from_coords(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Self {
        Self { min: Point::new(min_x, min_y), max: Point::new(max_x, max_y) }
    }

    /// Swap the axes that are reversed, producing `min <= max`.
    #[inline]
    pub fn canonical(self) -> Self {
        Self {
            min: Point::new(self.min.x.min(self.max.x), self.min.y.min(self.max.y)),
            max: Point::new(self.min.x.max(self.max.x), self.min.y.max(self.max.y)),
        }
    }

    /// Plan 9 spelling for [`Rectangle::canonical`].
    #[inline]
    pub fn canon(self) -> Self {
        self.canonical()
    }

    /// Long spelling for [`Rectangle::canonical`].
    #[inline]
    pub fn canonicalize(self) -> Self {
        self.canonical()
    }

    #[inline]
    pub fn is_canonical(&self) -> bool {
        self.min.x <= self.max.x && self.min.y <= self.max.y
    }

    #[inline(always)]
    pub fn dx(&self) -> i32 {
        self.max.x - self.min.x
    }

    #[inline(always)]
    pub fn dy(&self) -> i32 {
        self.max.y - self.min.y
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.min.x >= self.max.x || self.min.y >= self.max.y
    }

    #[inline(always)]
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.min.x && p.x < self.max.x && p.y >= self.min.y && p.y < self.max.y
    }

    #[inline(always)]
    pub fn contains_rect(&self, r: Rectangle) -> bool {
        r.min.x >= self.min.x
            && r.min.y >= self.min.y
            && r.max.x <= self.max.x
            && r.max.y <= self.max.y
    }

    #[inline]
    pub fn inset(&self, n: i32) -> Self {
        Self {
            min: Point::new(self.min.x + n, self.min.y + n),
            max: Point::new(self.max.x - n, self.max.y - n),
        }
    }

    #[inline]
    pub const fn checked_inset(&self, n: i32) -> Option<Self> {
        match (
            self.min.x.checked_add(n),
            self.min.y.checked_add(n),
            self.max.x.checked_sub(n),
            self.max.y.checked_sub(n),
        ) {
            (Some(x0), Some(y0), Some(x1), Some(y1)) => Some(Self::from_coords(x0, y0, x1, y1)),
            _ => None,
        }
    }

    #[inline]
    pub const fn add_pt(&self, p: Point) -> Self {
        Self { min: self.min.add(p), max: self.max.add(p) }
    }

    #[inline]
    pub const fn sub_pt(&self, p: Point) -> Self {
        Self { min: self.min.sub(p), max: self.max.sub(p) }
    }

    /// Plan 9 spelling for translating a rectangle by a point.
    #[inline]
    pub const fn add(&self, p: Point) -> Self {
        self.add_pt(p)
    }

    /// Plan 9 spelling for translating a rectangle by a point.
    #[inline]
    pub const fn sub(&self, p: Point) -> Self {
        self.sub_pt(p)
    }

    #[inline]
    pub const fn checked_add_pt(&self, p: Point) -> Option<Self> {
        match (self.min.checked_add(p), self.max.checked_add(p)) {
            (Some(min), Some(max)) => Some(Self { min, max }),
            _ => None,
        }
    }

    #[inline]
    pub const fn checked_sub_pt(&self, p: Point) -> Option<Self> {
        match (self.min.checked_sub(p), self.max.checked_sub(p)) {
            (Some(min), Some(max)) => Some(Self { min, max }),
            _ => None,
        }
    }

    #[inline]
    pub fn intersect(&self, other: Rectangle) -> Option<Rectangle> {
        let min_x = self.min.x.max(other.min.x);
        let min_y = self.min.y.max(other.min.y);
        let max_x = self.max.x.min(other.max.x);
        let max_y = self.max.y.min(other.max.y);
        (min_x < max_x && min_y < max_y).then(|| Rectangle::from_coords(min_x, min_y, max_x, max_y))
    }

    /// Plan 9 spelling for [`Rectangle::intersect`].
    #[inline]
    pub fn clip(&self, other: Rectangle) -> Option<Rectangle> {
        self.intersect(other)
    }

    #[inline]
    pub fn union(&self, other: Rectangle) -> Rectangle {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        Rectangle::from_coords(
            self.min.x.min(other.min.x),
            self.min.y.min(other.min.y),
            self.max.x.max(other.max.x),
            self.max.y.max(other.max.y),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalize_swaps_reversed_axes() {
        let r = Rectangle::from_coords(10, 4, 2, 8).canonical();
        assert_eq!(r, Rectangle::from_coords(2, 4, 10, 8));
        assert!(r.is_canonical());
    }

    #[test]
    fn contains_is_half_open_and_intersect_drops_touching_edges() {
        let r = Rectangle::from_coords(0, 0, 10, 10);
        assert!(r.contains(Point::new(0, 0)));
        assert!(r.contains(Point::new(9, 9)));
        assert!(!r.contains(Point::new(10, 9)));
        assert_eq!(r.intersect(Rectangle::from_coords(10, 0, 20, 10)), None);
        assert_eq!(
            r.intersect(Rectangle::from_coords(5, 5, 20, 20)),
            Some(Rectangle::from_coords(5, 5, 10, 10))
        );
    }

    #[test]
    fn arithmetic_and_checked_helpers() {
        let r = Rectangle::from_coords(1, 2, 5, 7);
        assert_eq!(r.dx(), 4);
        assert_eq!(r.dy(), 5);
        assert_eq!(r.add_pt(Point::new(3, 4)), Rectangle::from_coords(4, 6, 8, 11));
        assert_eq!(r.sub_pt(Point::new(1, 2)), Rectangle::from_coords(0, 0, 4, 5));
        assert_eq!(r.inset(1), Rectangle::from_coords(2, 3, 4, 6));
        assert_eq_checked(r, i32::MAX);
    }

    fn assert_eq_checked(r: Rectangle, n: i32) {
        assert_eq!(r.checked_inset(n), None);
        assert_eq!(
            Rectangle::from_coords(i32::MAX, 0, i32::MAX, 1).checked_add_pt(Point::new(1, 0)),
            None
        );
    }
}
