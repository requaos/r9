//! `aux/msexceltables`: read BIFF8 cell records out of a legacy `.xls`
//! workbook and render the first sheet as TSV.

use std::collections::BTreeMap;

/// The cells of one sheet: (row, column) to text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sheet {
    /// Cells by position.
    pub cells: BTreeMap<(u16, u16), String>,
}

impl Sheet {
    /// Render the sheet as tab-separated rows.
    pub fn to_tsv(&self) -> String {
        let Some(max_row) = self.cells.keys().map(|(row, _)| *row).max() else {
            return String::new();
        };
        let Some(max_col) = self.cells.keys().map(|(_, col)| *col).max() else {
            return String::new();
        };
        let mut out = String::new();
        for row in 0..=max_row {
            for col in 0..=max_col {
                if col > 0 {
                    out.push('\t');
                }
                out.push_str(self.cells.get(&(row, col)).map(String::as_str).unwrap_or(""));
            }
            out.push('\n');
        }
        out
    }
}

/// Parse the BIFF stream and answer the first sheet's cells.
pub fn parse_biff(bytes: &[u8]) -> Result<Sheet, String> {
    let mut strings: Vec<String> = Vec::new();
    let mut sheet = Sheet::default();
    let mut at = 0;
    while at + 4 <= bytes.len() {
        let kind = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        let length = u16::from_le_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
        at += 4;
        if bytes.len() < at + length {
            break;
        }
        let data = &bytes[at..at + length];
        at += length;
        match kind {
            0x00fc => strings = parse_sst(data)?,
            0x00fd => {
                if data.len() >= 10 {
                    let row = u16::from_le_bytes([data[0], data[1]]);
                    let col = u16::from_le_bytes([data[2], data[3]]);
                    let index = u32::from_le_bytes([data[6], data[7], data[8], data[9]]) as usize;
                    if let Some(text) = strings.get(index) {
                        sheet.cells.insert((row, col), text.clone());
                    }
                }
            }
            0x0204 => {
                if data.len() >= 8 {
                    let row = u16::from_le_bytes([data[0], data[1]]);
                    let col = u16::from_le_bytes([data[2], data[3]]);
                    let text_len = u16::from_le_bytes([data[6], data[7]]) as usize;
                    let text = data.get(8..8 + text_len).unwrap_or_default();
                    sheet.cells.insert((row, col), String::from_utf8_lossy(text).into_owned());
                }
            }
            0x0203 => {
                if data.len() >= 14 {
                    let row = u16::from_le_bytes([data[0], data[1]]);
                    let col = u16::from_le_bytes([data[2], data[3]]);
                    let number = f64::from_le_bytes([
                        data[6], data[7], data[8], data[9], data[10], data[11], data[12], data[13],
                    ]);
                    sheet.cells.insert((row, col), format_number(number));
                }
            }
            0x027e => {
                if data.len() >= 10 {
                    let row = u16::from_le_bytes([data[0], data[1]]);
                    let col = u16::from_le_bytes([data[2], data[3]]);
                    let rk = u32::from_le_bytes([data[6], data[7], data[8], data[9]]);
                    sheet.cells.insert((row, col), format_number(decode_rk(rk)));
                }
            }
            0x000a => {
                if !sheet.cells.is_empty() {
                    break;
                }
            }
            _ => {}
        }
    }
    Ok(sheet)
}

fn parse_sst(data: &[u8]) -> Result<Vec<String>, String> {
    if data.len() < 8 {
        return Err(String::from("short SST"));
    }
    let unique = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let mut strings = Vec::with_capacity(unique);
    let mut at = 8;
    for _ in 0..unique {
        if data.len() < at + 3 {
            break;
        }
        let chars = u16::from_le_bytes([data[at], data[at + 1]]) as usize;
        at += 2;
        let flags = data[at];
        at += 1;
        let high_byte = flags & 0x01 != 0;
        let extended = flags & 0x04 != 0;
        let rich = flags & 0x08 != 0;
        let mut runs = 0;
        let mut extension = 0;
        if rich {
            if data.len() < at + 2 {
                break;
            }
            runs = u16::from_le_bytes([data[at], data[at + 1]]) as usize;
            at += 2;
        }
        if extended {
            if data.len() < at + 4 {
                break;
            }
            extension =
                u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
            at += 4;
        }
        let need = if high_byte { chars * 2 } else { chars };
        if data.len() < at + need {
            break;
        }
        let text = if high_byte {
            let units: Vec<u16> = data[at..at + need]
                .chunks_exact(2)
                .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(&data[at..at + need]).into_owned()
        };
        at += need;
        at = at.saturating_add(runs * 4).min(data.len());
        at = at.saturating_add(extension).min(data.len());
        strings.push(text);
    }
    Ok(strings)
}

fn decode_rk(rk: u32) -> f64 {
    let divided = rk & 0x01 != 0;
    let integer = rk & 0x02 != 0;
    let mut value = if integer {
        f64::from((rk as i32) >> 2)
    } else {
        let bits = (u64::from(rk) & 0xffff_fffc) << 32;
        f64::from_bits(bits)
    };
    if divided {
        value /= 100.0;
    }
    value
}

fn format_number(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        format!("{}", number as i64)
    } else {
        format!("{number}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    fn sst(strings: &[&str]) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        data.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        for text in strings {
            data.extend_from_slice(&(text.len() as u16).to_le_bytes());
            data.push(0);
            data.extend_from_slice(text.as_bytes());
        }
        record(0x00fc, &data)
    }

    #[test]
    fn biff_records_become_tsv() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&record(0x0809, &[0; 4]));
        bytes.extend_from_slice(&sst(&["hello", "world"]));
        let mut label = Vec::new();
        label.extend_from_slice(&0u16.to_le_bytes());
        label.extend_from_slice(&0u16.to_le_bytes());
        label.extend_from_slice(&0u16.to_le_bytes());
        label.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&record(0x00fd, &label));
        let mut number = Vec::new();
        number.extend_from_slice(&0u16.to_le_bytes());
        number.extend_from_slice(&1u16.to_le_bytes());
        number.extend_from_slice(&0u16.to_le_bytes());
        number.extend_from_slice(&42.0f64.to_le_bytes());
        bytes.extend_from_slice(&record(0x0203, &number));
        let mut rk = Vec::new();
        rk.extend_from_slice(&1u16.to_le_bytes());
        rk.extend_from_slice(&0u16.to_le_bytes());
        rk.extend_from_slice(&0u16.to_le_bytes());
        let value = (3u32 << 2) | 0x02;
        rk.extend_from_slice(&value.to_le_bytes());
        bytes.extend_from_slice(&record(0x027e, &rk));
        bytes.extend_from_slice(&record(0x000a, &[]));
        let sheet = parse_biff(&bytes).unwrap();
        assert_eq!(sheet.cells[&(0, 0)], "hello");
        assert_eq!(sheet.cells[&(0, 1)], "42");
        assert_eq!(sheet.cells[&(1, 0)], "3");
        assert_eq!(sheet.to_tsv(), "hello\t42\n3\t\n");
    }

    #[test]
    fn rk_numbers_decode_integers_and_fractions() {
        assert_eq!(decode_rk((3 << 2) | 2), 3.0);
        assert_eq!(decode_rk((1234 << 2) | 3), 12.34);
        let float = 1.5f64;
        let bits = float.to_bits() >> 32;
        assert_eq!(decode_rk((bits as u32) & 0xffff_fffc), float);
    }

    #[test]
    fn malformed_records_do_not_panic() {
        let sheet = parse_biff(&[0xfc, 0x00, 0xff, 0xff]).unwrap();
        assert!(sheet.cells.is_empty());
        assert!(parse_biff(&[0xfc, 0x00, 0x01]).is_ok());
    }
}
