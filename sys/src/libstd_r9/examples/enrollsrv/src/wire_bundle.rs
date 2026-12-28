//! The fixed canonical claim request. Bundles and confirmations live in
//! `r9term_proto::enrollment` and [`crate::issue::wire`].

#![forbid(unsafe_code)]

/// A claim request is exactly 80 bytes.
pub const CLAIM_REQ_LEN: usize = 80;

/// An 80-byte claim for a staged canonical ticket.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ClaimRequest {
    /// The public ticket identifier.
    pub ticket_id: [u8; 16],
    /// The invitee's fresh X25519 public key.
    pub static_x25519_pub: [u8; 32],
    /// `Keyed_BLAKE3(one_time_token, static_x25519_pub)`.
    pub claim_mac: [u8; 32],
}

impl ClaimRequest {
    /// Decode exactly 80 bytes, refusing an all-zero X25519 key before a
    /// ticket is burned.
    pub fn from_bytes(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() != CLAIM_REQ_LEN {
            return Err("claim request must be exactly 80 bytes");
        }
        let mut ticket_id = [0u8; 16];
        let mut static_x25519_pub = [0u8; 32];
        let mut claim_mac = [0u8; 32];
        ticket_id.copy_from_slice(&buf[0..16]);
        static_x25519_pub.copy_from_slice(&buf[16..48]);
        claim_mac.copy_from_slice(&buf[48..80]);
        if static_x25519_pub == [0u8; 32] {
            return Err("all-zero X25519 public key rejected");
        }
        Ok(Self { ticket_id, static_x25519_pub, claim_mac })
    }

    /// Encode the request.
    pub fn to_bytes(&self) -> [u8; CLAIM_REQ_LEN] {
        let mut out = [0u8; CLAIM_REQ_LEN];
        out[0..16].copy_from_slice(&self.ticket_id);
        out[16..48].copy_from_slice(&self.static_x25519_pub);
        out[48..80].copy_from_slice(&self.claim_mac);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_request_round_trips_and_rejects_zero_key() {
        let req = ClaimRequest {
            ticket_id: [0x11; 16],
            static_x25519_pub: [0x22; 32],
            claim_mac: [0x33; 32],
        };
        let bytes = req.to_bytes();
        assert_eq!(bytes.len(), CLAIM_REQ_LEN);
        assert_eq!(ClaimRequest::from_bytes(&bytes), Ok(req));
        let mut zero = bytes;
        zero[16..48].fill(0);
        assert_eq!(ClaimRequest::from_bytes(&zero), Err("all-zero X25519 public key rejected"));
        assert_eq!(
            ClaimRequest::from_bytes(&bytes[..79]),
            Err("claim request must be exactly 80 bytes")
        );
        let mut old = vec![0u8; 500];
        old[..5].copy_from_slice(b"R9EB1");
        assert!(ClaimRequest::from_bytes(&old).is_err());
    }
}
