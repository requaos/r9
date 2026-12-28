//! Camera2 luminance-plane QR decoding.
//!
//! The Android JNI surface is intentionally outside this crate's host core:
//! `decode_luma_plane_r9qr` is pure safe Rust over the `YUV_420_888` Plane 0
//! buffer and is exercised by the host gate below.

#![forbid(unsafe_code)]

use rqrr::PreparedImage;

/// The URI scheme the scanner accepts.
pub const R9_QR_URI_PREFIX: &str = "r9enroll://";

/// Decode the first canonical `r9enroll://` QR in an 8-bit luminance plane.
///
/// `row_stride` is the hardware ISP's row padding; pixels beyond `width` are
/// ignored.  Invalid or short buffers return `None`.
pub fn decode_luma_plane_r9qr(
    y_plane: &[u8],
    width: usize,
    height: usize,
    row_stride: usize,
) -> Option<String> {
    if width == 0
        || height == 0
        || row_stride < width
        || y_plane.len() < row_stride.checked_mul(height - 1)?.checked_add(width)?
    {
        return None;
    }
    let mut image =
        PreparedImage::prepare_from_greyscale(width, height, |x, y| y_plane[y * row_stride + x]);
    for grid in image.detect_grids() {
        if let Ok((_meta, content)) = grid.decode()
            && content.starts_with(R9_QR_URI_PREFIX)
        {
            return Some(content);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENROLLMENT_URI: &str =
        "r9enroll://R9QR-host-camera-gate-0123456789abcdefghijklmnopqrstuvwxyz";
    const ENROLLMENT_MATRIX: [&str; 37] = [
        "1111111011111110001100110001101111111",
        "1000001001101010101010101100101000001",
        "1011101000111000010111010010001011101",
        "1011101011111001100110000110101011101",
        "1011101011001000000011110111001011101",
        "1000001010110100101100000110001000001",
        "1111111010101010101010101010101111111",
        "0000000011100011011011011000100000000",
        "1000101111011001001001110000011111001",
        "0110010100111010100110110001100010000",
        "0110111110010100110010111001111001000",
        "1011010100100010011001101000011010100",
        "0010011110010111111111101001101000100",
        "1110110011010111010011010110100111000",
        "0010111110101011001010111001011000100",
        "1111110000100110000011110011100110100",
        "0010111111100010100110000000011100101",
        "1100110100001010001100010001100010010",
        "1011001111110111000101110111001110010",
        "0010100110000101110111001011001100111",
        "0100011001110100111011001001101100101",
        "1010110001011011000001010100100011100",
        "0100101111111001110000011101011001000",
        "0011010000011000011010100001111110100",
        "0110001101110010001100100001011101100",
        "1100110011010000100111010101100011010",
        "0011111010010100100011011101101011100",
        "0010110010101000011001011011001100100",
        "1111001011101011111101101001111110111",
        "0000000011001111010000010101100010010",
        "1111111010100101001011111100101011010",
        "1000001000010111000001011011100010110",
        "1011101010010100100110010000111110100",
        "1011101001100010001100110100111101001",
        "1011101000010011011100010011100100100",
        "1000001001100111110111011001011110110",
        "1111111010001100111011101011010000111",
    ];
    const OTHER_MATRIX: [&str; 29] = [
        "11111110100010011100001111111",
        "10000010101110001001001000001",
        "10111010111000011010101011101",
        "10111010000110001111101011101",
        "10111010111000111011001011101",
        "10000010000100011100001000001",
        "11111110101010101010101111111",
        "00000000010011011000000000000",
        "10011111101001001100010010111",
        "01110000011001001011010110110",
        "01010011110001010100010010100",
        "01101001001001000101101001001",
        "11001111000001010000101100001",
        "01001100101111111110101111111",
        "00000010100001011101100110101",
        "00010000001110010010001010101",
        "10010111010000100001100101000",
        "11000100011001110101100010110",
        "11001011100000010011001111001",
        "11010101010010101010010001100",
        "11101111011001111100111111110",
        "00000000110110110110100011000",
        "11111110110110111001101011000",
        "10000010100000100101100010000",
        "10111010110011101001111111011",
        "10111010101011011110000100001",
        "10111010001100011001010110111",
        "10000010010100100010010111101",
        "11111110101011100001111010000",
    ];

    fn luma_from_matrix(
        matrix: &[&str],
        scale: usize,
        stride_pad: usize,
    ) -> (Vec<u8>, usize, usize, usize) {
        let quiet = 4usize;
        let size = matrix.len();
        let side = (size + quiet * 2) * scale;
        let stride = side + stride_pad;
        let mut plane = vec![0xFFu8; stride * side];
        for y in 0..side {
            for x in 0..side {
                let mx = x / scale;
                let my = y / scale;
                let dark = mx >= quiet
                    && my >= quiet
                    && mx < quiet + size
                    && my < quiet + size
                    && matrix[my - quiet].as_bytes()[mx - quiet] == b'1';
                if dark {
                    plane[y * stride + x] = 0;
                }
            }
        }
        (plane, side, side, stride)
    }

    #[test]
    fn decodes_a_canonical_ticket_through_a_padded_y_plane() {
        let (plane, width, height, stride) = luma_from_matrix(&ENROLLMENT_MATRIX, 5, 32);
        assert_eq!(
            decode_luma_plane_r9qr(&plane, width, height, stride).as_deref(),
            Some(ENROLLMENT_URI)
        );
    }

    #[test]
    fn rejects_non_enrollment_qr_and_short_buffers() {
        let (plane, width, height, stride) = luma_from_matrix(&OTHER_MATRIX, 4, 0);
        assert_eq!(decode_luma_plane_r9qr(&plane, width, height, stride), None);
        assert_eq!(decode_luma_plane_r9qr(&plane, width, height, width - 1), None);
        assert_eq!(decode_luma_plane_r9qr(&plane[..10], width, height, stride), None);
    }
}
