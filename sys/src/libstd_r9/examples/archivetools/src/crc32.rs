//! CRC-32 (IEEE 802.3), the checksum gzip, lzip and zip carry.

/// The CRC-32 of `bytes`.
pub fn crc32(bytes: &[u8]) -> u32 {
    crc32fast::hash(bytes)
}
