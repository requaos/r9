#![forbid(unsafe_code)]

//! `r9nvram` vault records and transactional A/B storage.
//!
//! The fixed binary format is implemented first; the A/B transaction layer
//! follows in a later commit.

pub const SLOT_A_OFFSET: u64 = 0x0000_0000;
pub const SLOT_B_OFFSET: u64 = 0x0020_0000;
pub const OPERATOR_SUBVAULT_REL_OFFSET: u64 = 0x0010_0000;
pub const HEADER_LEN: usize = 112;
pub const AAD_LEN: usize = 80;
pub const MAX_VAULT_PAYLOAD: usize = 65_536;
