//! Host contract tests for the complete-frame 2D scanout flush helper.
//! The dirty hint is a scheduling/diagnostic hint only; every hint shape
//! must write and present the same complete in-bounds frame.

use port::devdraw::{Framebuffer2D, Rect};
use port::devgpu::{
    flush_scanout_frame, scanout_frame_rect, scanout_rect_bytes, GpuRect, ScanoutFrame,
};

fn pattern_fb(width: u32, height: u32, seed: u32) -> Framebuffer2D {
    let mut fb = Framebuffer2D::new(width, height, 0);
    for y in 0..height {
        for x in 0..width {
            let r = (x * 31 + y * 17 + seed) & 0xFF;
            let g = (x * 13 + y * 29 + seed * 3) & 0xFF;
            let b = (x * 7 + y * 11 + seed * 5) & 0xFF;
            fb.put_pixel(x as i32, y as i32, (r << 24) | (g << 16) | (b << 8) | 0xFF);
        }
    }
    fb
}

fn expected_row(fb: &Framebuffer2D, y: u32, width: u32) -> Vec<u8> {
    let mut row = Vec::new();
    for x in 0..width {
        let pixel = fb.pixel(x as i32, y as i32).expect("source pixel");
        row.extend_from_slice(&pixel.rotate_right(8).to_le_bytes());
    }
    row
}

fn run_flush(
    scanout_width: u32,
    scanout_height: u32,
    fb: &Framebuffer2D,
    dirty: Option<Rect>,
) -> (Vec<u8>, Option<ScanoutFrame>, Vec<(usize, Vec<u8>)>) {
    let backing_len = scanout_width as usize * scanout_height as usize * 4;
    let mut backing = vec![0xA5u8; backing_len];
    let mut writes = Vec::new();
    let frame = flush_scanout_frame(
        scanout_width,
        scanout_height,
        backing_len,
        fb,
        dirty,
        |offset, row| {
            writes.push((offset, row.to_vec()));
            backing[offset..offset + row.len()].copy_from_slice(row);
        },
    )
    .expect("full-frame flush");
    (backing, frame, writes)
}

#[test]
fn every_dirty_hint_shape_presents_the_same_complete_frame() {
    let fb = pattern_fb(8, 4, 3);
    let hints = [
        None,
        Some(Rect::from_coords(0, 0, 1, 1)),
        Some(Rect::from_coords(7, 3, 8, 4)),
        Some(Rect::from_coords(0, 0, 4, 4)),
        Some(Rect::from_coords(4, 0, 8, 4)),
        Some(Rect::from_coords(3, 2, 3, 2)),
        Some(Rect::from_coords(-50, -20, -1, -1)),
        Some(Rect::from_coords(100, 100, 200, 200)),
    ];
    let baseline = run_flush(8, 4, &fb, None);
    let baseline_frame = baseline.1.as_ref().expect("frame");
    assert_eq!(baseline_frame.rect, GpuRect::new(0, 0, 8, 4));
    assert_eq!(baseline_frame.bytes, 0..128);
    for (y, &(offset, ref row)) in baseline.2.iter().enumerate() {
        assert_eq!(offset, y * 32);
        assert_eq!(row, &expected_row(&fb, y as u32, 8));
    }
    for hint in hints {
        let run = run_flush(8, 4, &fb, hint);
        assert_eq!(run.0, baseline.0, "hint {hint:?} changed the presented pixels");
        assert_eq!(run.1, baseline.1, "hint {hint:?} changed the presented frame");
        assert_eq!(run.2, baseline.2, "hint {hint:?} changed the written rows");
        assert!(run.0.iter().all(|&byte| byte != 0xA5), "hint {hint:?} left sentinels");
    }
}

#[test]
fn pixel_conversion_stride_padding_and_exact_byte_range() {
    let fb = pattern_fb(4, 2, 9);
    let (backing, frame, writes) = run_flush(6, 3, &fb, Some(Rect::from_coords(1, 0, 2, 1)));
    let frame = frame.expect("in-bounds frame");
    assert_eq!(frame.rect, GpuRect::new(0, 0, 4, 2));
    // Row 0 starts at 0; row 1 starts at the 6-pixel scanout stride (24).
    // The range includes row 0's tail padding (16..24) and stops at the end
    // of row 1's copied pixels (40), before row 1's padding and row 2.
    assert_eq!(frame.bytes, 0..40);
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[0].0, 0);
    assert_eq!(writes[0].1, expected_row(&fb, 0, 4));
    assert_eq!(writes[1].0, 24);
    assert_eq!(writes[1].1, expected_row(&fb, 1, 4));

    // Exact B,G,R,A byte order for Plan 9's 0x112233FF word.
    let mut one = Framebuffer2D::new(1, 1, 0);
    one.put_pixel(0, 0, 0x1122_33FF);
    let (one_backing, one_frame, _) =
        run_flush(1, 1, &one, Some(Rect::from_coords(0, 0, 0, 0)));
    assert_eq!(one_frame.expect("one pixel").bytes, 0..4);
    assert_eq!(&one_backing[..4], &[0x33, 0x22, 0x11, 0xFF]);

    assert!(backing[0..16].iter().all(|&byte| byte != 0xA5));
    assert_eq!(&backing[16..24], &[0xA5; 8], "row 0 padding untouched");
    assert!(backing[24..40].iter().all(|&byte| byte != 0xA5));
    assert_eq!(&backing[40..48], &[0xA5; 8], "row 1 padding untouched");
    assert_eq!(&backing[48..], &[0xA5; 24], "row 2 untouched");
}

#[test]
fn size_mismatches_clip_without_out_of_bounds_access() {
    let small_fb = pattern_fb(3, 2, 1);
    let (backing, frame, _) = run_flush(5, 4, &small_fb, None);
    assert_eq!(frame.expect("clipped frame").rect, GpuRect::new(0, 0, 3, 2));
    let mut expected = vec![0xA5u8; 5 * 4 * 4];
    expected[0..12].copy_from_slice(&expected_row(&small_fb, 0, 3));
    expected[20..32].copy_from_slice(&expected_row(&small_fb, 1, 3));
    assert_eq!(backing, expected);

    let large_fb = pattern_fb(7, 5, 2);
    let (backing, frame, _) = run_flush(4, 3, &large_fb, None);
    let frame = frame.expect("clipped frame");
    assert_eq!(frame.rect, GpuRect::new(0, 0, 4, 3));
    assert_eq!(frame.bytes, 0..48);
    for y in 0..3u32 {
        let row = &backing[y as usize * 16..y as usize * 16 + 16];
        assert_eq!(row, expected_row(&large_fb, y, 4));
    }

    let zero_w = Framebuffer2D::new(0, 5, 0xFFFF_FFFF);
    assert_eq!(run_flush(4, 3, &zero_w, None).1, None);
    let zero_h = Framebuffer2D::new(5, 0, 0xFFFF_FFFF);
    assert_eq!(run_flush(4, 3, &zero_h, None).1, None);
    assert_eq!(scanout_frame_rect(0, 3, &large_fb), None);
    assert_eq!(scanout_frame_rect(4, 0, &large_fb), None);

    let mut writes = 0usize;
    assert_eq!(
        flush_scanout_frame(4, 3, 47, &large_fb, None, |_, _| writes += 1),
        Err("devgpu: the row is outside the scanout")
    );
    assert_eq!(writes, 0, "invalid backing must be rejected before writes");
    assert_eq!(
        scanout_rect_bytes(4, 3, 48, GpuRect::new(0, 0, 4, 3)),
        Ok(0..48)
    );
    assert_eq!(
        scanout_rect_bytes(4, 3, 48, GpuRect::new(1, 0, 4, 1)),
        Err("devgpu: the rectangle is outside the scanout")
    );
}

#[test]
fn resize_then_complete_frame_on_the_new_mode() {
    let old_fb = pattern_fb(4, 2, 4);
    let (old_backing, old_frame, _) = run_flush(4, 2, &old_fb, Some(Rect::from_coords(0, 0, 1, 1)));
    let old_frame = old_frame.expect("old frame");
    assert_eq!(old_frame.rect, GpuRect::new(0, 0, 4, 2));
    assert_eq!(old_frame.bytes, 0..32);

    let new_fb = pattern_fb(6, 3, 8);
    let (new_backing, new_frame, _) =
        run_flush(6, 3, &new_fb, Some(Rect::from_coords(5, 2, 6, 3)));
    let frame = new_frame.expect("new frame");
    assert_eq!(frame.rect, GpuRect::new(0, 0, 6, 3));
    assert_eq!(frame.bytes, 0..72);
    assert_eq!(new_backing.len(), 72);
    for y in 0..3u32 {
        let row = &new_backing[y as usize * 24..y as usize * 24 + 24];
        assert_eq!(row, expected_row(&new_fb, y, 6));
    }
    assert_ne!(old_backing.len(), new_backing.len());
}
