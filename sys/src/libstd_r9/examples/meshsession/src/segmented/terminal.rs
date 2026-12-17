//! Explicit r9mesh3 terminal bootstrap. Long-lived keys stay behind the local RPC.

use super::{Exchange, Kind, Rpc};
use r9term_proto::handshake::{BootstrapSecrets, TerminalBootstrap, TerminalIdentity};
use std::io::{Read, Write};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub const MSIZE: u32 = 65_536;

pub fn profile(name: &str) -> Result<String, String> {
    if !(1..=64).contains(&name.len())
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err("invalid v2 profile".into());
    }
    Ok(format!("profile={name}"))
}

pub struct Channel {
    pub session_secret: Zeroizing<[u8; 32]>,
    pub token: Zeroizing<[u8; 32]>,
    pub h0: [u8; 32],
    pub peer: [u8; 16],
    pub msize: u32,
    identity: TerminalIdentity,
}

impl From<BootstrapSecrets> for Channel {
    fn from(old: BootstrapSecrets) -> Self {
        Self {
            session_secret: old.session_secret,
            token: Zeroizing::new(old.cap_grant.cap_token),
            h0: old.h0,
            peer: old.peer_node_id,
            msize: old.negotiated_msize,
            identity: TerminalIdentity::Legacy {
                uid: u32::from_le_bytes(old.cap_grant.principal_uid_le),
                groups: u64::from_le_bytes(old.cap_grant.groups_mask_le),
            },
        }
    }
}

impl Channel {
    pub fn bootstrap(&self) -> TerminalBootstrap<'_> {
        TerminalBootstrap {
            secret: &self.session_secret,
            transcript: &self.h0,
            token: &self.token,
            peer: self.peer,
            msize: self.msize,
            identity: self.identity,
        }
    }
}

pub fn dial(
    conn: &mut (impl Read + Write),
    rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
    name: &str,
    service: &str,
    user: &str,
) -> Result<Channel, String> {
    if !matches!(service, "/mnt/cpu" | "/mnt/export")
        || user.is_empty()
        || user.chars().any(char::is_control)
    {
        return Err("invalid v2 terminal request".into());
    }
    let stop = AtomicBool::new(false);
    let exchange = Exchange::new(conn, Instant::now() + Duration::from_secs(60), &stop);
    let (pending, msg1) = rpc.client(&profile(name)?)?;
    let (msg2, h0) = exchange.raw_client(service, user, &msg1)?;
    let done = pending.finish(&msg2)?;
    done.expect(Kind::ClientDone)?;
    let peer = done[64..80].try_into().unwrap();
    if peer == [0; 16] || done[..32] == [0; 32] || done[32..64] == [0; 32] {
        return Err("invalid protected client result".into());
    }
    Ok(Channel {
        session_secret: Zeroizing::new(done[..32].try_into().unwrap()),
        token: Zeroizing::new(done[32..64].try_into().unwrap()),
        peer,
        h0,
        msize: MSIZE,
        identity: TerminalIdentity::Certified,
    })
}
