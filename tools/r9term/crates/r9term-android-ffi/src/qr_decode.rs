//! Camera2 luminance-plane QR decoding.
//!
//! The Android JNI surface is intentionally outside this crate's host core:
//! `decode_luma_plane_r9qr` is pure safe Rust over the `YUV_420_888` Plane 0
//! buffer and is exercised by the host gate below.

#![forbid(unsafe_code)]

use rqrr::PreparedImage;

/// The URI scheme the scanner accepts.
pub const R9_QR_URI_PREFIX: &str = "r9enroll://v1/";

/// Decode the first `r9enroll://v1/` QR in an 8-bit luminance plane.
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
    use domctl::qr_iso18004::QrMatrix;

    fn luma_from_matrix(
        qr: &QrMatrix,
        scale: usize,
        stride_pad: usize,
    ) -> (Vec<u8>, usize, usize, usize) {
        let quiet = 4usize;
        let side = (qr.size + quiet * 2) * scale;
        let stride = side + stride_pad;
        let mut plane = vec![0xFFu8; stride * side];
        for y in 0..side {
            for x in 0..side {
                let mx = x / scale;
                let my = y / scale;
                let dark = mx >= quiet
                    && my >= quiet
                    && mx < quiet + qr.size
                    && my < quiet + qr.size
                    && qr.get(mx - quiet, my - quiet);
                if dark {
                    plane[y * stride + x] = 0;
                }
            }
        }
        (plane, side, side, stride)
    }

    #[test]
    fn decodes_a_domctl_ticket_through_a_padded_y_plane() {
        let uri = "r9enroll://v1/R9QR1-host-camera-gate-0123456789abcdefghijklmnopqrstuvwxyz";
        let qr = QrMatrix::encode_bytes_ecc_m(uri.as_bytes()).expect("encode");
        let (plane, width, height, stride) = luma_from_matrix(&qr, 5, 32);
        assert_eq!(decode_luma_plane_r9qr(&plane, width, height, stride).as_deref(), Some(uri));
    }

    #[test]
    fn rejects_non_enrollment_qr_and_short_buffers() {
        let qr =
            QrMatrix::encode_bytes_ecc_m(b"https://example.com/not-enrollment").expect("encode");
        let (plane, width, height, stride) = luma_from_matrix(&qr, 4, 0);
        assert_eq!(decode_luma_plane_r9qr(&plane, width, height, stride), None);
        assert_eq!(decode_luma_plane_r9qr(&plane, width, height, width - 1), None);
        assert_eq!(decode_luma_plane_r9qr(&plane[..10], width, height, stride), None);
    }
}
