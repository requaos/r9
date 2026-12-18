//! Headless QR presentation: two module rows per Unicode half-block cell,
//! with a four-module quiet zone and the six-digit SAS banner.

#![forbid(unsafe_code)]

use std::io::{self, Write};

use crate::invite::InviteSummary;
use crate::qr_iso18004::QrMatrix;

/// The ISO quiet zone width in modules.
pub const QUIET_ZONE: isize = 4;

/// Render the QR matrix and SAS banner to `out`.
///
/// `dark_terminal_bg` selects the glyph polarity for dark serial/SSH consoles;
/// the default light-paper polarity suits `rio` and `acme`.
pub fn write_qr_utf8<W: Write>(
    out: &mut W,
    qr: &QrMatrix,
    invite: &InviteSummary,
    dark_terminal_bg: bool,
) -> io::Result<()> {
    let sas_hi = invite.sas_digits / 1_000;
    let sas_lo = invite.sas_digits % 1_000;

    writeln!(out, "┌──────────────────────────────────────────────────────────────┐")?;
    writeln!(
        out,
        "│ Plan r9 Mesh Enrollment (9P2000.aead)   QR v{:02} ({}x{})     │",
        qr.version, qr.size, qr.size
    )?;
    writeln!(out, "│ Domain : {:<20} Principal : {:<18} │", invite.domain, invite.label_user)?;
    writeln!(
        out,
        "│ Verify 6-Digit SAS on r9term :  [ {:03}-{:03} ]  Groups: 0x{:04x} │",
        sas_hi,
        sas_lo,
        invite.groups_mask & 0xFFFF
    )?;
    if let Some(ttl) = invite.ttl_secs {
        writeln!(out, "│ Mode   : Single-Use Online Ticket (Expires in {:>4}s)        │", ttl)?;
    } else {
        writeln!(out, "│ Mode   : Air-Gapped Pre-Signed MeshCert Bundle               │")?;
    }
    writeln!(out, "└──────────────────────────────────────────────────────────────┘")?;

    write_matrix(out, qr, dark_terminal_bg)
}

/// Render just the modules and quiet zone, independently of the invitation format.
pub fn write_matrix<W: Write>(out: &mut W, qr: &QrMatrix, dark_terminal_bg: bool) -> io::Result<()> {
    let min_coord = -QUIET_ZONE;
    let max_coord = qr.size as isize + QUIET_ZONE;

    let is_dark = |x: isize, y: isize| -> bool {
        if x >= 0 && y >= 0 && (x as usize) < qr.size && (y as usize) < qr.size {
            qr.get(x as usize, y as usize)
        } else {
            false
        }
    };

    let mut y = min_coord;
    while y < max_coord {
        let mut line = String::with_capacity((max_coord - min_coord) as usize * 3 + 4);
        line.push_str("  ");
        for x in min_coord..max_coord {
            let top_dark = is_dark(x, y);
            let bot_dark = if y + 1 < max_coord { is_dark(x, y + 1) } else { false };
            let ch = if dark_terminal_bg {
                match (top_dark, bot_dark) {
                    (true, true) => ' ',
                    (true, false) => '▄',
                    (false, true) => '▀',
                    (false, false) => '█',
                }
            } else {
                match (top_dark, bot_dark) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                }
            };
            line.push(ch);
        }
        writeln!(out, "{line}")?;
        y += 2;
    }

    writeln!(out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invite::InviteSummary;

    fn summary() -> InviteSummary {
        InviteSummary {
            qr_uri: "r9enroll://v1/xx".to_string(),
            domain: "lab.r9".to_string(),
            label_user: "larry".to_string(),
            sas_digits: 482_910,
            ttl_secs: Some(300),
            groups_mask: 0x05,
            ticket_path: None,
        }
    }

    #[test]
    fn renders_the_full_matrix_with_quiet_zone() {
        let qr = QrMatrix::encode_bytes_ecc_m(b"r9enroll://v1/xx").expect("encode");
        let mut out = Vec::new();
        write_qr_utf8(&mut out, &qr, &summary(), false).expect("render");
        let text = String::from_utf8(out).expect("utf8");
        assert!(text.contains("SAS on r9term :  [ 482-910 ]"));
        let rows: Vec<&str> = text.lines().skip(6).filter(|l| !l.is_empty()).collect();
        assert_eq!(rows.len(), (qr.size + 8).div_ceil(2));
        assert_eq!(rows[0].chars().count(), qr.size + 8 + 2);
    }

    #[test]
    fn dark_polarity_inverts_the_fields() {
        let qr = QrMatrix::encode_bytes_ecc_m(b"x").expect("encode");
        let mut light = Vec::new();
        let mut dark = Vec::new();
        write_qr_utf8(&mut light, &qr, &summary(), false).expect("light");
        write_qr_utf8(&mut dark, &qr, &summary(), true).expect("dark");
        assert_ne!(light, dark);
    }

    fn glyph_bits(ch: char, dark_bg: bool) -> (bool, bool) {
        if dark_bg {
            match ch {
                ' ' => (true, true),
                '▄' => (true, false),
                '▀' => (false, true),
                '█' => (false, false),
                _ => panic!("unexpected glyph {ch:?}"),
            }
        } else {
            match ch {
                '█' => (true, true),
                '▀' => (true, false),
                '▄' => (false, true),
                ' ' => (false, false),
                _ => panic!("unexpected glyph {ch:?}"),
            }
        }
    }

    #[test]
    fn every_module_survives_the_glyph_mapping() {
        let qr = QrMatrix::encode_bytes_ecc_m(b"r9enroll://v1/module-map").expect("encode");
        for dark_bg in [false, true] {
            let mut out = Vec::new();
            write_qr_utf8(&mut out, &qr, &summary(), dark_bg).expect("render");
            let text = String::from_utf8(out).expect("utf8");
            let rows: Vec<&str> = text.lines().skip(6).filter(|l| !l.is_empty()).collect();
            let span = qr.size + 8;
            for (row_idx, line) in rows.iter().enumerate() {
                let chars: Vec<char> = line.chars().collect();
                assert_eq!(chars[0], ' ');
                assert_eq!(chars[1], ' ');
                for x in 0..span {
                    let (top, bot) = glyph_bits(chars[x + 2], dark_bg);
                    for (which, got) in [(0usize, top), (1usize, bot)] {
                        let y = row_idx * 2 + which;
                        if y >= span {
                            continue;
                        }
                        let expected = {
                            let mx = x as isize - QUIET_ZONE;
                            let my = y as isize - QUIET_ZONE;
                            mx >= 0
                                && my >= 0
                                && (mx as usize) < qr.size
                                && (my as usize) < qr.size
                                && qr.get(mx as usize, my as usize)
                        };
                        assert_eq!(got, expected, "dark_bg={dark_bg} x={x} y={y}");
                    }
                }
            }
        }
    }
}
