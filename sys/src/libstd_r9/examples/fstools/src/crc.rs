//! CRC-32 (IEEE), shared by the GPT header and the replica database.

/// The CRC-32 of `bytes`.
pub fn crc32(bytes: &[u8]) -> u32 {
    crc32fast::hash(bytes)
}
