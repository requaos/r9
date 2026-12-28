use super::{Error, MAX_BUNDLE_LEN, MIN_BUNDLE_LEN, ParsedBundle, authority};
use crypto::identity::{Domain, NodeId, RootPin};
use crypto::mac::{Blake3, blake3_keyed};
use crypto::noise_ik::node_id_from_pubkey;
use zeroize::Zeroizing;

pub const URI_PREFIX: &str = "r9enroll://";
pub const MAX_URI_LEN: usize = 666;
pub const MAX_QR_LEN: usize = 491;
const MAGIC: &[u8; 5] = b"R9QR\0";
const ONLINE: u8 = 1;
const OFFLINE: u8 = 2;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn file_digest(bytes: &[u8]) -> [u8; 32] {
    let mut hash = Blake3::new();
    hash.update(b"r9 enrollment file\0");
    hash.update(bytes);
    hash.finalize()
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], Error> {
    let (bytes, rest) = input.split_first_chunk().ok_or(Error::Length)?;
    *input = rest;
    Ok(*bytes)
}

fn text<'a>(input: &mut &'a [u8]) -> Result<&'a str, Error> {
    let [len] = take(input)?;
    let (bytes, rest) = input.split_at_checked(usize::from(len)).ok_or(Error::Length)?;
    *input = rest;
    core::str::from_utf8(bytes).map_err(|_| Error::InvalidUtf8)
}

fn text_len(value: &str) -> Result<usize, Error> {
    if value.is_empty() || value.len() > usize::from(u8::MAX) {
        return Err(Error::Length);
    }
    Ok(1 + value.len())
}

/// Keyed BLAKE3 with the 32-byte key `r9 qr sas` padded with zeros,
/// reduced modulo 1,000,000.
pub fn compute_six_digit_sas(payload: &[u8]) -> u32 {
    let mut key = [0u8; 32];
    key[..9].copy_from_slice(b"r9 qr sas");
    let digest = blake3_keyed(&key, payload);
    u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000
}

pub enum QrKind {
    OnlineTicket {
        gateway_node: NodeId,
        gateway_x25519_pub: [u8; 32],
        one_time_token: Zeroizing<[u8; 32]>,
        enroll_endpoint: String,
    },
    OfflineFile {
        file_bytes: u32,
        digest: [u8; 32],
    },
}

/// A well-formed invitation, not proof of a trusted scan. Compare the SAS separately.
pub struct EnrollmentQr {
    anchor: RootPin,
    domain: String,
    gateway: String,
    kind: QrKind,
}

impl EnrollmentQr {
    pub fn online(
        anchor: RootPin,
        domain: &str,
        gateway: &str,
        gateway_x25519_pub: [u8; 32],
        one_time_token: [u8; 32],
        enroll_endpoint: &str,
    ) -> Result<Self, Error> {
        text_len(enroll_endpoint)?;
        let kind = QrKind::OnlineTicket {
            gateway_node: NodeId(node_id_from_pubkey(&gateway_x25519_pub)),
            gateway_x25519_pub,
            one_time_token: Zeroizing::new(one_time_token),
            enroll_endpoint: enroll_endpoint.to_owned(),
        };
        Self::new(anchor, domain, gateway, kind)
    }

    /// Commit to the original bytes, not a reserialization. The producer must trust its input.
    pub fn offline(
        anchor: RootPin,
        domain: &str,
        gateway: &str,
        bundle: &ParsedBundle<'_>,
    ) -> Result<Self, Error> {
        if bundle.header.root != anchor {
            return Err(Error::AnchorMismatch);
        }
        let kind = QrKind::OfflineFile {
            file_bytes: u32::try_from(bundle.bytes.len()).map_err(|_| Error::Limit)?,
            digest: file_digest(bundle.bytes),
        };
        Self::new(anchor, domain, gateway, kind)
    }

    fn new(anchor: RootPin, domain: &str, gateway: &str, kind: QrKind) -> Result<Self, Error> {
        let common = 56 + text_len(domain)? + text_len(gateway)?;
        if anchor.domain != Domain::from_name(domain) {
            return Err(Error::AnchorMismatch);
        }
        if anchor.key.ed25519_pub == [0; 32] {
            return Err(Error::InvalidField);
        }
        let extra = match &kind {
            QrKind::OnlineTicket {
                gateway_node,
                gateway_x25519_pub,
                one_time_token,
                enroll_endpoint,
            } => {
                if *gateway_x25519_pub == [0; 32]
                    || gateway_node.0 != node_id_from_pubkey(gateway_x25519_pub)
                {
                    return Err(Error::GatewayMismatch);
                }
                if **one_time_token == [0; 32] {
                    return Err(Error::InvalidField);
                }
                80 + text_len(enroll_endpoint)?
            }
            QrKind::OfflineFile { file_bytes, .. } => {
                let len = usize::try_from(*file_bytes).map_err(|_| Error::Limit)?;
                if !(MIN_BUNDLE_LEN..=MAX_BUNDLE_LEN).contains(&len) {
                    return Err(Error::Length);
                }
                36
            }
        };
        if common + extra > MAX_QR_LEN {
            return Err(Error::Limit);
        }
        Ok(Self { anchor, domain: domain.to_owned(), gateway: gateway.to_owned(), kind })
    }

    pub fn from_bytes(mut raw: &[u8]) -> Result<Self, Error> {
        if raw.len() > MAX_QR_LEN {
            return Err(Error::Limit);
        }
        if &take(&mut raw)? != MAGIC {
            return Err(Error::Unsupported);
        }
        let [tag] = take(&mut raw)?;
        let key = authority(take(&mut raw)?, take(&mut raw)?, take(&mut raw)?)?;
        let domain = text(&mut raw)?;
        let anchor = RootPin { domain: Domain::from_name(domain), key };
        let (gateway, kind) = match tag {
            ONLINE => {
                let gateway_node = NodeId(take(&mut raw)?);
                let gateway_x25519_pub = take(&mut raw)?;
                let one_time_token = Zeroizing::new(take(&mut raw)?);
                let gateway = text(&mut raw)?;
                let enroll_endpoint = text(&mut raw)?.to_owned();
                (
                    gateway,
                    QrKind::OnlineTicket {
                        gateway_node,
                        gateway_x25519_pub,
                        one_time_token,
                        enroll_endpoint,
                    },
                )
            }
            OFFLINE => {
                let gateway = text(&mut raw)?;
                let file_bytes = u32::from_le_bytes(take(&mut raw)?);
                let digest = take(&mut raw)?;
                (gateway, QrKind::OfflineFile { file_bytes, digest })
            }
            _ => return Err(Error::Unsupported),
        };
        if !raw.is_empty() {
            return Err(Error::Length);
        }
        Self::new(anchor, domain, gateway, kind)
    }

    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        fn put(out: &mut Vec<u8>, text: &str) {
            out.push(u8::try_from(text.len()).unwrap());
            out.extend_from_slice(text.as_bytes());
        }
        let mut out = Zeroizing::new(Vec::with_capacity(MAX_QR_LEN));
        out.extend(MAGIC);
        out.push(match self.kind {
            QrKind::OnlineTicket { .. } => ONLINE,
            QrKind::OfflineFile { .. } => OFFLINE,
        });
        out.extend(self.anchor.key.kid.get().to_le_bytes());
        out.extend(self.anchor.key.issuer_id.as_bytes());
        out.extend(self.anchor.key.ed25519_pub);
        put(&mut out, &self.domain);
        match &self.kind {
            QrKind::OnlineTicket {
                gateway_node,
                gateway_x25519_pub,
                one_time_token,
                enroll_endpoint,
            } => {
                out.extend(gateway_node.0);
                out.extend(gateway_x25519_pub);
                out.extend_from_slice(one_time_token.as_ref());
                put(&mut out, &self.gateway);
                put(&mut out, enroll_endpoint);
            }
            QrKind::OfflineFile { file_bytes, digest } => {
                put(&mut out, &self.gateway);
                out.extend(file_bytes.to_le_bytes());
                out.extend(digest);
            }
        }
        out
    }

    pub fn from_uri(uri: &str) -> Result<Self, Error> {
        if uri.len() > MAX_URI_LEN {
            return Err(Error::Limit);
        }
        let input = uri.strip_prefix(URI_PREFIX).ok_or(Error::Unsupported)?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_QR_LEN));
        let mut acc = 0u16;
        let mut bits = 0;
        for c in input.bytes() {
            let value = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'-' => 62,
                b'_' => 63,
                _ => return Err(Error::InvalidBase64),
            };
            acc = (acc << 6) | u16::from(value);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                bytes.push((acc >> bits) as u8);
            }
        }
        if bits == 6 || acc & ((1 << bits) - 1) != 0 {
            return Err(Error::InvalidBase64);
        }
        Self::from_bytes(&bytes)
    }

    pub fn to_uri(&self) -> Zeroizing<String> {
        let mut uri = Zeroizing::new(String::with_capacity(MAX_URI_LEN));
        uri.push_str(URI_PREFIX);
        let mut acc = 0u16;
        let mut bits = 0;
        for &byte in self.to_bytes().iter() {
            acc = (acc << 8) | u16::from(byte);
            bits += 8;
            while bits >= 6 {
                bits -= 6;
                uri.push(char::from(ALPHABET[usize::from((acc >> bits) & 63)]));
            }
        }
        if bits != 0 {
            uri.push(char::from(ALPHABET[usize::from((acc << (6 - bits)) & 63)]));
        }
        uri
    }

    pub fn sas_digits(&self) -> u32 {
        compute_six_digit_sas(&self.to_bytes())
    }

    pub fn anchor(&self) -> &RootPin {
        &self.anchor
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    pub fn gateway(&self) -> &str {
        &self.gateway
    }

    pub fn kind(&self) -> &QrKind {
        &self.kind
    }

    /// Preflight only the length and digest. `verify_offline` also checks the anchor and chains.
    pub fn check_file_commitment(&self, bytes: &[u8]) -> Result<(), Error> {
        let QrKind::OfflineFile { file_bytes, digest } = self.kind else {
            return Err(Error::WrongKind);
        };
        if usize::try_from(file_bytes).map_err(|_| Error::Limit)? != bytes.len() {
            return Err(Error::Length);
        }
        if file_digest(bytes) != digest {
            return Err(Error::FileDigest);
        }
        Ok(())
    }
}
