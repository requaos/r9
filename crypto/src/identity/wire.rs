//! Canonical identity wire magics, widths, limits, and signature labels.
//!
//! These are the single owners for the canonical `R9MC`, `R9CRED\0\0`,
//! `R9CRL\0\0\0`, `R9US`, and `R9LOGIN\0` envelopes. Decoders reject every
//! retired magic, version byte, and label.

use ds::idset64::Limits;

pub use crate::mac::{AUTHDOM_HASH_DOMAIN, AUTHKEY_BIND_DOMAIN};

pub const CERT_MAGIC: &[u8; 4] = b"R9MC";
pub const CERT_LEN: usize = 256;
pub const CERT_TBS_LEN: usize = 192;
pub const CERT_LABEL: &[u8] = b"r9 mesh cert\0";

pub const GROUP_LIMITS: Limits = Limits {
    bytes: 65_536,
    buckets: 2_048,
    containers: 4_096,
    members: 1_048_576,
    charge: 704 * 1024,
};
pub const GROUP_LABEL: &[u8] = b"r9 mesh groups\0";

pub const CREDENTIAL_MAGIC: &[u8; 8] = b"R9CRED\0\0";
pub const CREDENTIAL_HEADER_LEN: usize = 16;
pub const MAX_DIRECT_LEN: usize = CREDENTIAL_HEADER_LEN + CERT_LEN + GROUP_LIMITS.bytes;
pub const MAX_CREDENTIAL_LEN: usize = CREDENTIAL_HEADER_LEN + 2 * (CERT_LEN + GROUP_LIMITS.bytes);

pub const CRL_MAGIC: &[u8; 8] = b"R9CRL\0\0\0";
pub const CRL_LABEL: &[u8] = b"r9 mesh crl\0";
pub const CRL_HEADER_LEN: usize = 176;
pub const CRL_TBS_LEN: usize = 112;
pub const MAX_CRL_ISSUERS: usize = 4096;
pub const MAX_REVOCATIONS_PER_UPDATE: usize = 4096;
pub const CRL_LIMITS: Limits = Limits {
    bytes: 16 * 1024 * 1024,
    buckets: 262_144,
    containers: 524_288,
    members: 1 << 32,
    charge: 96 * 1024 * 1024,
};
pub const MAX_CRL_LEN: usize = CRL_HEADER_LEN + 16 * MAX_CRL_ISSUERS + CRL_LIMITS.bytes;

pub const DIRECTORY_MAGIC: &[u8; 4] = b"R9US";
pub const DIRECTORY_HEADER_LEN: usize = 160;
pub const DIRECTORY_TBS_LEN: usize = 96;
pub const USERS_SIG_LABEL: &[u8] = b"r9 mesh users sig\0";
pub const DIRECTORY_MAX_BODY: usize = 1 << 20;
pub const DIRECTORY_MAX_ROWS: usize = 65_536;
pub const DIRECTORY_MAX_LINE: usize = 4096;

pub const LOGIN_MAGIC: &[u8; 8] = b"R9LOGIN\0";
pub const LOGIN_HEADER_LEN: usize = 128;
pub const LOGIN_MAX_BYTES: usize =
    LOGIN_HEADER_LEN + MAX_CREDENTIAL_LEN + GROUP_LIMITS.bytes;
