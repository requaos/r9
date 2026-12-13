//! `tdraw` — libdraw's `wordsperline` geometry probe.
//!
//! The donor prints `wordsperline(Rect(x0, y0, x1, y1), depth)` with a
//! literal `n` after `%d`.  The tier-1 sweep only asserts a leading
//! decimal (`[0-9]*`), so the probe keeps the donor's exact bytes.
#![forbid(unsafe_code)]

use std::io::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rectangle {
    pub min: Point,
    pub max: Point,
}

impl Rectangle {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { min: Point { x: x0, y: y0 }, max: Point { x: x1, y: y1 } }
    }
}

/// libdraw's local image clip state; `replclipr`'s devdraw message is
/// the only part that needs a display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub repl: bool,
    pub clipr: Rectangle,
}

pub fn tdraw(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if args.len() != 5 {
        return Err("usage: tdraw x0 y0 x1 y1 depth".into());
    }
    let mut v = [0i32; 5];
    for (slot, word) in v.iter_mut().zip(args) {
        *slot = word.parse().map_err(|_| format!("tdraw: {word}: not an integer"))?;
    }
    if !(1..=32).contains(&v[4]) {
        return Err(format!("tdraw: depth {} outside 1..=32", v[4]));
    }
    write!(out, "{}n", wordsperline(Rectangle::new(v[0], v[1], v[2], v[3]), v[4]))
        .map_err(|err| err.to_string())
}

/// libdraw's `wordsperline`, 64-bit units.
pub fn wordsperline(r: Rectangle, d: i32) -> i64 {
    unitsperline(r, d, 64)
}

/// libdraw's `bytesperline`, 8-bit units.
pub fn bytesperline(r: Rectangle, d: i32) -> i64 {
    unitsperline(r, d, 8)
}

fn unitsperline(r: Rectangle, d: i32, bitsperunit: i64) -> i64 {
    assert!((1..=32).contains(&d), "depth {d} outside 1..=32");
    let d = i64::from(d);
    if r.min.x >= 0 {
        let mut l = (i64::from(r.max.x) * d + bitsperunit - 1) / bitsperunit;
        l -= i64::from(r.min.x) * d / bitsperunit;
        l
    } else {
        let t = (-i64::from(r.min.x) * d + bitsperunit - 1) / bitsperunit;
        t + (i64::from(r.max.x) * d + bitsperunit - 1) / bitsperunit
    }
}

/// libdraw's `rectclip`: clip `r` in place to `b`, false if disjoint.
pub fn rectclip(r: &mut Rectangle, b: Rectangle) -> bool {
    if !(r.min.x < b.max.x && b.min.x < r.max.x && r.min.y < b.max.y && b.min.y < r.max.y) {
        return false;
    }
    if r.min.x < b.min.x {
        r.min.x = b.min.x;
    }
    if r.min.y < b.min.y {
        r.min.y = b.min.y;
    }
    if r.max.x > b.max.x {
        r.max.x = b.max.x;
    }
    if r.max.y > b.max.y {
        r.max.y = b.max.y;
    }
    true
}

/// libdraw's `replclipr` state update (`repl != 0` normalizes to 1).
pub fn replclipr(clip: &mut Clip, repl: i32, r: Rectangle) {
    clip.repl = repl != 0;
    clip.clipr = r;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(args: &[&str]) -> (Result<(), String>, String) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut out = Vec::new();
        let result = tdraw(&args, &mut out);
        (result, String::from_utf8(out).unwrap())
    }

    #[test]
    fn the_marker_is_the_donor_line() {
        let (result, text) = draw(&["0", "0", "8", "8", "32"]);
        assert!(result.is_ok());
        assert_eq!(text, "4n");
    }

    #[test]
    fn negative_coordinates_take_the_positive_divide_arm() {
        let (result, text) = draw(&["-1", "0", "8", "8", "32"]);
        assert!(result.is_ok());
        assert_eq!(text, "5n");
    }

    #[test]
    fn words_and_bytes_per_line_match_libdraw() {
        assert_eq!(wordsperline(Rectangle::new(0, 0, 8, 8), 32), 4);
        assert_eq!(wordsperline(Rectangle::new(-1, 0, 8, 8), 32), 5);
        assert_eq!(wordsperline(Rectangle::new(0, 0, 8, 8), 1), 1);
        assert_eq!(bytesperline(Rectangle::new(0, 0, 8, 8), 32), 32);
        assert_eq!(bytesperline(Rectangle::new(-1, 0, 8, 8), 32), 36);
    }

    #[test]
    fn clips_follow_rectclip() {
        let mut inside = Rectangle::new(0, 0, 10, 10);
        assert!(rectclip(&mut inside, Rectangle::new(5, 5, 20, 20)));
        assert_eq!(inside, Rectangle::new(5, 5, 10, 10));

        let mut outside = Rectangle::new(0, 0, 4, 4);
        assert!(!rectclip(&mut outside, Rectangle::new(5, 5, 20, 20)));
        assert_eq!(outside, Rectangle::new(0, 0, 4, 4));

        let mut touching = Rectangle::new(0, 0, 5, 5);
        assert!(!rectclip(&mut touching, Rectangle::new(5, 5, 9, 9)));

        let mut clip = Clip { repl: false, clipr: Rectangle::new(0, 0, 1, 1) };
        replclipr(&mut clip, 7, Rectangle::new(1, 2, 3, 4));
        assert!(clip.repl);
        assert_eq!(clip.clipr, Rectangle::new(1, 2, 3, 4));
        replclipr(&mut clip, 0, Rectangle::new(0, 0, 2, 2));
        assert!(!clip.repl);
    }

    #[test]
    fn malformed_arguments_are_usage_errors() {
        let (result, text) = draw(&["0", "0", "8", "8"]);
        assert!(result.is_err());
        assert!(text.is_empty());

        let (result, text) = draw(&["0", "0", "8", "8", "eight"]);
        assert!(result.is_err());
        assert!(text.is_empty());

        let (result, text) = draw(&["0", "0", "8", "8", "0"]);
        assert!(result.is_err());
        assert!(text.is_empty());

        let (result, text) = draw(&["0", "0", "8", "8", "33"]);
        assert!(result.is_err());
        assert!(text.is_empty());
    }
}
