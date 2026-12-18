//! Full-width mesh identifiers, R9MC v2 / R9CRED02 credentials and R9CRL002 revocation.
//!
//! [`ParsedCredential`] checks framing, field bindings and canonical group commitments.
//! Its claims are untrusted. Only [`ParsedCredential::verify`] checks the pinned chain,
//! peer key, validity, revocation snapshot and delegated ceiling. [`VerifiedCredential`]
//! exposes grants, before projection or local policy; it is not a session or capability.
//!
//! [`VerifiedCrl::verify`] authenticates a complete domain list. [`CrlState::publish`]
//! admits updates, and [`CrlState::fresh`] gates each use as a [`Revocations`] view.
//! Existing protocols still use [`crate::cert`]. A v2 error is terminal: no legacy
//! decoding or anonymous fallback.

use core::{fmt, str::FromStr};

mod credential;
pub mod directory;
pub mod login;
mod revocation;
pub use credential::*;
pub use revocation::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdError {
    InvalidDecimal,
    InvalidHex,
    Overflow,
    Zero,
}

fn decimal(text: &str) -> Result<u64, IdError> {
    if text.len() > 20 {
        return Err(IdError::Overflow);
    }
    if text.is_empty()
        || (text.len() > 1 && text.starts_with('0'))
        || !text.as_bytes().iter().all(u8::is_ascii_digit)
    {
        return Err(IdError::InvalidDecimal);
    }
    text.parse().map_err(|_| IdError::Overflow)
}

macro_rules! nonzero_id {
    ($name:ident, $int:ty) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(core::num::NonZero<$int>);

        impl $name {
            pub const fn new(value: $int) -> Result<Self, IdError> {
                match core::num::NonZero::new(value) {
                    Some(n) => Ok(Self(n)),
                    None => Err(IdError::Zero),
                }
            }

            pub const fn get(self) -> $int {
                self.0.get()
            }
        }

        impl FromStr for $name {
            type Err = IdError;
            fn from_str(text: &str) -> Result<Self, IdError> {
                Self::new(decimal(text)?.try_into().map_err(|_| IdError::Overflow)?)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

nonzero_id!(Uid, u64);
nonzero_id!(Serial, u64);
nonzero_id!(KeyId, u16);

/// Every value, including zero, names a group in its domain.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Gid(pub u64);

impl FromStr for Gid {
    type Err = IdError;
    fn from_str(text: &str) -> Result<Self, IdError> {
        decimal(text).map(Self)
    }
}

impl fmt::Display for Gid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Domain(pub [u8; 16]);

impl Domain {
    pub fn from_name(name: &str) -> Self {
        Self(crate::cert::hash_auth_domain(name))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NodeId(pub [u8; 16]);

/// Stable across signing-key rotations. Ordering is lexicographic in wire order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct IssuerId([u8; 16]);

impl IssuerId {
    pub fn new(bytes: [u8; 16]) -> Result<Self, IdError> {
        if bytes == [0; 16] { Err(IdError::Zero) } else { Ok(Self(bytes)) }
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

fn hex_id(text: &str) -> Result<[u8; 16], IdError> {
    fn nibble(byte: u8) -> Result<u8, IdError> {
        match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            _ => Err(IdError::InvalidHex),
        }
    }
    if text.len() != 32 {
        return Err(IdError::InvalidHex);
    }
    let mut bytes = [0; 16];
    for (out, pair) in bytes.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        *out = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Ok(bytes)
}

macro_rules! binary_text {
    ($name:ident, $make:expr) => {
        impl FromStr for $name {
            type Err = IdError;
            fn from_str(text: &str) -> Result<Self, IdError> {
                $make(hex_id(text)?)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                for byte in self.0 {
                    write!(f, "{byte:02x}")?;
                }
                Ok(())
            }
        }
    };
}

binary_text!(Domain, |bytes| Ok(Domain(bytes)));
binary_text!(NodeId, |bytes| Ok(NodeId(bytes)));
binary_text!(IssuerId, IssuerId::new);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Principal {
    Anonymous,
    Node(Domain, NodeId),
    User(Domain, Uid),
}

/// Revocation key. A KID selects a key, never a serial namespace.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CertificateRef {
    pub domain: Domain,
    pub issuer_id: IssuerId,
    pub serial: Serial,
}
