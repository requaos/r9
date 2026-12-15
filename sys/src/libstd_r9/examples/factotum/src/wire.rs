//! Plan 9 authentication wire formats — pinned against Harvey's
//! `sys/include/authsrv.h`, `sys/src/libauthsrv/conv*.c`, `nvcsum.c`,
//! `factotum/util.c` (`convAI2M`), and `libauth/auth_proxy.c` (`convM2AI`).

use crate::des::{self, DES_KEY_LEN};
use crate::keyring::zeroize_bytes;

pub const ANAMELEN: usize = 28;
pub const AERRLEN: usize = 64;
pub const DOMLEN: usize = 48;
pub const CHALLEN: usize = 8;
pub const CONFIGLEN: usize = 14;

pub const TICKREQLEN: usize = 3 * ANAMELEN + CHALLEN + DOMLEN + 1; // 141
pub const TICKETLEN: usize = CHALLEN + 2 * ANAMELEN + DES_KEY_LEN + 1; // 72
pub const AUTHENTLEN: usize = CHALLEN + 4 + 1; // 13
pub const NVRSAFE_LEN: usize =
    DES_KEY_LEN + 1 + DES_KEY_LEN + 1 + CONFIGLEN + 1 + ANAMELEN + 1 + DOMLEN + 1; // 109

pub const AUTH_TREQ: u8 = 1;
pub const AUTH_CHAL: u8 = 2;
pub const AUTH_PASS: u8 = 3;
pub const AUTH_OK: u8 = 4;
pub const AUTH_ERR: u8 = 5;

pub const AUTH_TS: u8 = 64;
pub const AUTH_TC: u8 = 65;
pub const AUTH_AS: u8 = 66;
pub const AUTH_AC: u8 = 67;
pub const AUTH_TP: u8 = 68;
pub const AUTH_HR: u8 = 69;

fn copy_cstr(dst: &mut [u8], src: &[u8]) {
    dst.fill(0);
    let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    let n = end.min(dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&src[..n]);
}

fn read_cstr(src: &[u8]) -> Vec<u8> {
    // Donor convM2* forces the last byte to 0 before reading as a C string.
    let cap = src.len().saturating_sub(1);
    let end = src[..cap].iter().position(|&b| b == 0).unwrap_or(cap);
    src[..end].to_vec()
}

/// Ticket request (`Ticketreq`, 141 bytes, unencrypted; `convTR2M`/`convM2TR`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticketreq {
    pub r#type: u8,
    pub authid: Vec<u8>,
    pub authdom: Vec<u8>,
    pub chal: [u8; CHALLEN],
    pub hostid: Vec<u8>,
    pub uid: Vec<u8>,
}

impl Ticketreq {
    pub fn encode(&self) -> [u8; TICKREQLEN] {
        let mut out = [0u8; TICKREQLEN];
        out[0] = self.r#type;
        copy_cstr(&mut out[1..1 + ANAMELEN], &self.authid);
        copy_cstr(&mut out[29..29 + DOMLEN], &self.authdom);
        out[77..77 + CHALLEN].copy_from_slice(&self.chal);
        copy_cstr(&mut out[85..85 + ANAMELEN], &self.hostid);
        copy_cstr(&mut out[113..113 + ANAMELEN], &self.uid);
        out
    }

    pub fn decode(wire: &[u8; TICKREQLEN]) -> Self {
        let mut chal = [0u8; CHALLEN];
        chal.copy_from_slice(&wire[77..77 + CHALLEN]);
        Self {
            r#type: wire[0],
            authid: read_cstr(&wire[1..1 + ANAMELEN]),
            authdom: read_cstr(&wire[29..29 + DOMLEN]),
            chal,
            hostid: read_cstr(&wire[85..85 + ANAMELEN]),
            uid: read_cstr(&wire[113..113 + ANAMELEN]),
        }
    }
}

/// Authentication ticket (`Ticket`, 72 bytes, optionally encrypted with a
/// 7-byte DES key; `convT2M`/`convM2T`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub num: u8,
    pub chal: [u8; CHALLEN],
    pub cuid: Vec<u8>,
    pub suid: Vec<u8>,
    pub key: [u8; DES_KEY_LEN],
}

impl Ticket {
    pub fn encode(&self, key: Option<&[u8; DES_KEY_LEN]>) -> [u8; TICKETLEN] {
        let mut out = [0u8; TICKETLEN];
        out[0] = self.num;
        out[1..1 + CHALLEN].copy_from_slice(&self.chal);
        copy_cstr(&mut out[9..9 + ANAMELEN], &self.cuid);
        copy_cstr(&mut out[37..37 + ANAMELEN], &self.suid);
        out[65..65 + DES_KEY_LEN].copy_from_slice(&self.key);
        if let Some(k) = key {
            des::encrypt(k, &mut out);
        }
        out
    }

    pub fn decode(wire: &[u8; TICKETLEN], key: Option<&[u8; DES_KEY_LEN]>) -> Self {
        let mut buf = *wire;
        if let Some(k) = key {
            des::decrypt(k, &mut buf);
        }
        let mut chal = [0u8; CHALLEN];
        chal.copy_from_slice(&buf[1..1 + CHALLEN]);
        let mut tkey = [0u8; DES_KEY_LEN];
        tkey.copy_from_slice(&buf[65..65 + DES_KEY_LEN]);
        let out = Self {
            num: buf[0],
            chal,
            cuid: read_cstr(&buf[9..9 + ANAMELEN]),
            suid: read_cstr(&buf[37..37 + ANAMELEN]),
            key: tkey,
        };
        zeroize_bytes(&mut buf);
        out
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.key);
    }
}

/// Mutual-authentication proof (`Authenticator`, 13 bytes, little-endian `id`,
/// optionally encrypted with the ticket session key; `convA2M`/`convM2A`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authenticator {
    pub num: u8,
    pub chal: [u8; CHALLEN],
    pub id: u32,
}

impl Authenticator {
    pub fn encode(&self, key: Option<&[u8; DES_KEY_LEN]>) -> [u8; AUTHENTLEN] {
        let mut out = [0u8; AUTHENTLEN];
        out[0] = self.num;
        out[1..1 + CHALLEN].copy_from_slice(&self.chal);
        out[9..13].copy_from_slice(&self.id.to_le_bytes());
        if let Some(k) = key {
            des::encrypt(k, &mut out);
        }
        out
    }

    pub fn decode(wire: &[u8; AUTHENTLEN], key: Option<&[u8; DES_KEY_LEN]>) -> Self {
        let mut buf = *wire;
        if let Some(k) = key {
            des::decrypt(k, &mut buf);
        }
        let num = buf[0];
        let mut chal = [0u8; CHALLEN];
        chal.copy_from_slice(&buf[1..1 + CHALLEN]);
        let id = u32::from_le_bytes([buf[9], buf[10], buf[11], buf[12]]);
        zeroize_bytes(&mut buf);
        Self { num, chal, id }
    }
}

/// Authentication outcome returned by `authinfo` RPC (`convAI2M`/`convM2AI`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthInfo {
    pub cuid: Vec<u8>,
    pub suid: Vec<u8>,
    pub cap: Vec<u8>,
    pub secret: Vec<u8>,
}

impl AuthInfo {
    /// Marshal into `buf` following Harvey's `convAI2M` (`util.c:218-266`):
    /// four 16-bit LE length-prefixed byte strings.  Like the donor's
    /// `p + n + BIT16SZ >= e`, requires at least one byte spare past the last
    /// field (so `buf.len() > total_len`).
    pub fn encode_into(&self, buf: &mut [u8]) -> Option<usize> {
        let mut pos = 0usize;
        for field in [&self.cuid, &self.suid, &self.cap, &self.secret] {
            let n = u16::try_from(field.len()).ok()? as usize;
            if pos + 2 + n >= buf.len() {
                return None;
            }
            buf[pos..pos + 2].copy_from_slice(&(n as u16).to_le_bytes());
            buf[pos + 2..pos + 2 + n].copy_from_slice(field);
            pos += 2 + n;
        }
        Some(pos)
    }

    /// Marshal into a freshly sized vector.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let total = 8 + self.cuid.len() + self.suid.len() + self.cap.len() + self.secret.len();
        let mut buf = vec![0u8; total + 1];
        let n = self.encode_into(&mut buf)?;
        buf.truncate(n);
        Some(buf)
    }

    /// Unmarshal the wire form (`libauth/auth_proxy.c:48-84`).
    pub fn decode(wire: &[u8]) -> Option<(Self, usize)> {
        let mut pos = 0usize;
        let mut next = || -> Option<Vec<u8>> {
            if pos + 2 > wire.len() {
                return None;
            }
            let n = u16::from_le_bytes([wire[pos], wire[pos + 1]]) as usize;
            pos += 2;
            if pos + n > wire.len() {
                return None;
            }
            let v = wire[pos..pos + n].to_vec();
            pos += n;
            Some(v)
        };
        let cuid = next()?;
        let suid = next()?;
        let cap = next()?;
        let secret = next()?;
        Some((Self { cuid, suid, cap, secret }, pos))
    }
}

impl Drop for AuthInfo {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.cap);
        zeroize_bytes(&mut self.secret);
    }
}

/// Plan 9 NVRAM checksum (`libauthsrv/nvcsum.c:6-16`): starts at 9 and adds
/// every byte modulo 256.
pub fn nvcsum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(9u8, |acc, &b| acc.wrapping_add(b))
}

/// Decoded 109-byte Plan 9 NVRAM block (`Nvrsafe`, `authsrv.h:141-157`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nvrsafe {
    pub machkey: [u8; DES_KEY_LEN],
    pub authkey: [u8; DES_KEY_LEN],
    pub config: Vec<u8>,
    pub authid: Vec<u8>,
    pub authdom: Vec<u8>,
}

impl Nvrsafe {
    /// Decode and verify `machsum`, `authidsum`, `authdomsum`, and non-empty
    /// `authid`/`authdom` (matching `libauthsrv/readnvram.c:299-311`).
    pub fn decode(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() < NVRSAFE_LEN {
            return Err("nvram too short");
        }
        let mut machkey = [0u8; DES_KEY_LEN];
        machkey.copy_from_slice(&bytes[0..7]);
        if nvcsum(&machkey) != bytes[7] {
            return Err("bad authentication password");
        }
        let mut authkey = [0u8; DES_KEY_LEN];
        authkey.copy_from_slice(&bytes[8..15]);
        let config_raw = &bytes[16..30];
        let authid_raw = &bytes[31..59];
        if nvcsum(authid_raw) != bytes[59] {
            return Err("bad authentication id");
        }
        let authdom_raw = &bytes[60..108];
        if nvcsum(authdom_raw) != bytes[108] {
            return Err("bad authentication domain");
        }
        let authid = read_cstr(authid_raw);
        let authdom = read_cstr(authdom_raw);
        if authid.is_empty() || authdom.is_empty() {
            return Err("empty nvram authid or authdom");
        }
        let config_end = config_raw.iter().position(|&b| b == 0).unwrap_or(config_raw.len());
        Ok(Self { machkey, authkey, config: config_raw[..config_end].to_vec(), authid, authdom })
    }
}

impl Drop for Nvrsafe {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.machkey);
        zeroize_bytes(&mut self.authkey);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_sizes_match_donor_constants() {
        assert_eq!(TICKREQLEN, 141);
        assert_eq!(TICKETLEN, 72);
        assert_eq!(AUTHENTLEN, 13);
        assert_eq!(NVRSAFE_LEN, 109);
    }

    #[test]
    fn ticket_ticketreq_authenticator_and_authinfo_round_trip() {
        let key = des::passtokey(b"secretpass");
        let t = Ticket {
            num: AUTH_TS,
            chal: *b"12345678",
            cuid: b"glenda".to_vec(),
            suid: b"bootes".to_vec(),
            key: [1, 2, 3, 4, 5, 6, 7],
        };
        let enc = t.encode(Some(&key));
        assert_ne!(enc, t.encode(None));
        assert_eq!(Ticket::decode(&enc, Some(&key)), t);

        let a = Authenticator { num: AUTH_AC, chal: *b"87654321", id: 0x0102_0304 };
        let a_plain = a.encode(None);
        assert_eq!(&a_plain[9..13], &[0x04, 0x03, 0x02, 0x01]);
        let a_enc = a.encode(Some(&t.key));
        assert_eq!(Authenticator::decode(&a_enc, Some(&t.key)), a);

        let tr = Ticketreq {
            r#type: AUTH_TREQ,
            authid: b"bootes".to_vec(),
            authdom: b"DEMO-harvey".to_vec(),
            chal: *b"abcdefgh",
            hostid: b"glenda".to_vec(),
            uid: b"glenda".to_vec(),
        };
        assert_eq!(Ticketreq::decode(&tr.encode()), tr);

        let ai = AuthInfo {
            cuid: b"glenda".to_vec(),
            suid: b"glenda".to_vec(),
            cap: b"glenda@glenda@AAAA".to_vec(),
            secret: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        let wire = ai.encode().unwrap();
        let (back, took) = AuthInfo::decode(&wire).unwrap();
        assert_eq!(took, wire.len());
        assert_eq!(back, ai);
        // Donor convAI2M boundary: exact length fails, +1 succeeds.
        let mut exact = vec![0u8; wire.len()];
        assert!(ai.encode_into(&mut exact).is_none());
        let mut plus_one = vec![0u8; wire.len() + 1];
        assert_eq!(ai.encode_into(&mut plus_one), Some(wire.len()));
    }

    #[test]
    fn nvrsafe_verifies_checksums() {
        let mut raw = [0u8; NVRSAFE_LEN];
        raw[0..7].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7]);
        raw[7] = nvcsum(&raw[0..7]);
        raw[31..37].copy_from_slice(b"bootes");
        raw[59] = nvcsum(&raw[31..59]);
        raw[60..71].copy_from_slice(b"DEMO-harvey");
        raw[108] = nvcsum(&raw[60..108]);
        let nvr = Nvrsafe::decode(&raw).unwrap();
        assert_eq!(nvr.authid, b"bootes");
        assert_eq!(nvr.authdom, b"DEMO-harvey");
        raw[59] ^= 1;
        assert_eq!(Nvrsafe::decode(&raw), Err("bad authentication id"));
    }
}
