//! The handshake's own framing, for services that are not 9P (rexexec, rx,
//! login).  The client says hello and Message 1 in one write; the server
//! answers a status byte and Message 2, or a refusal.  Both ends hash every
//! byte, in order, into `H_0`.
//!
//! ```text
//! C->S  "r9mesh1\0" aname[s] uname[s] Msg1[296]       s = u16 LE length + bytes
//! C->S  "r9mesh2\0" aname[s] uname[s] Msg1[s]         Msg1 with a chain block
//! S->C  0x00 Msg2[112]          accepted
//! S->C  0x01 reason[s]          refused
//! ```

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crypto::mac::Blake3;
use crypto::noise_ik::{MSG1_LEN, MSG1_MAX_LEN, MSG2_LEN};

use crate::factotum::InitiatorFactotum;
use crate::ninep::{AuthenticatedClientIdentity, FactotumRpc};

/// The hello's first eight bytes.
pub const MAGIC: &[u8; 8] = b"r9mesh1\0";
/// The hello of a Message 1 longer than 296 bytes, which carries its length.
pub const MAGIC_CHAINED: &[u8; 8] = b"r9mesh2\0";
const MAX_STR: usize = 256;

pub(super) fn put_str(out: &mut Vec<u8>, s: &str) -> Result<(), String> {
    if s.len() > MAX_STR {
        return Err("hello string too long".into());
    }
    out.extend_from_slice(&(s.len() as u16).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

pub(super) fn read_exact<R: Read + ?Sized>(
    r: &mut R,
    buf: &mut [u8],
    t: &mut Blake3,
) -> Result<(), String> {
    r.read_exact(buf).map_err(|e| format!("handshake read: {e}"))?;
    t.update(buf);
    Ok(())
}

pub(super) fn get_str<R: Read + ?Sized>(r: &mut R, t: &mut Blake3) -> Result<String, String> {
    let mut len = [0u8; 2];
    read_exact(r, &mut len, t)?;
    let len = u16::from_le_bytes(len) as usize;
    if len > MAX_STR {
        return Err("hello string too long".into());
    }
    let mut buf = vec![0u8; len];
    read_exact(r, &mut buf, t)?;
    String::from_utf8(buf).map_err(|_| "hello string is not UTF-8".to_string())
}

pub(super) fn send<W: Write + ?Sized>(
    w: &mut W,
    bytes: &[u8],
    t: &mut Blake3,
) -> Result<(), String> {
    t.update(bytes);
    w.write_all(bytes).and_then(|_| w.flush()).map_err(|e| format!("handshake write: {e}"))
}

/// The client: returns the factotum's done and `H_0`.
pub fn client<S: Read + Write + ?Sized, F: InitiatorFactotum>(
    stream: &mut S,
    factotum: &mut F,
    params: &str,
    aname: &str,
    uname: &str,
) -> Result<(crate::factotum::ClientDone, [u8; 32]), String> {
    let mut t = Blake3::new();
    let msg1 = factotum.start_client(params)?;
    let chained = msg1.len() != MSG1_LEN;
    let mut hello = if chained { MAGIC_CHAINED } else { MAGIC }.to_vec();
    put_str(&mut hello, aname)?;
    put_str(&mut hello, uname)?;
    if chained {
        hello.extend_from_slice(&(msg1.len() as u16).to_le_bytes());
    }
    hello.extend_from_slice(&msg1);
    send(stream, &hello, &mut t)?;
    let mut status = [0u8; 1];
    read_exact(stream, &mut status, &mut t)?;
    if status[0] != 0 {
        let reason = get_str(stream, &mut t).unwrap_or_else(|e| e);
        return Err(format!("server refused: {reason}"));
    }
    let mut msg2 = [0u8; MSG2_LEN];
    read_exact(stream, &mut msg2, &mut t)?;
    let done = factotum.finish(&msg2)?;
    Ok((done, t.finalize()))
}

/// What the server learned: the session user and the grant.
pub struct ServerOutcome {
    pub uname: String,
    pub session_secret: [u8; 32],
    pub identity: AuthenticatedClientIdentity,
    pub peer: crate::ninep::FactotumPeer,
    pub h0: [u8; 32],
}

impl ServerOutcome {
    pub(crate) fn mesh_identity(&self) -> crate::MeshIdentity {
        crate::MeshIdentity {
            cap: self.peer.cap.clone(),
            groups: self.peer.groups.clone(),
            ..crate::MeshIdentity::from_grant(self.uname.clone(), &self.identity)
        }
    }
}

impl Drop for ServerOutcome {
    fn drop(&mut self) {
        self.session_secret.fill(0);
        core::hint::black_box(&self.session_secret);
    }
}

/// The server: accepts `aname` alone, and enforces the CRL's freshness and
/// the caller's revocation ([`crate::crl`]), `required_groups` and the
/// user factotum names ([`crate::derive_user`]) before Message 2 leaves.
pub fn server<S: Read + Write + ?Sized, F: FactotumRpc>(
    stream: &mut S,
    factotum: &mut F,
    dom: &str,
    aname: &str,
    required_groups: u64,
    interactive: bool,
    crl: Option<&crate::LiveCrl>,
) -> Result<ServerOutcome, String> {
    server_with(stream, factotum, dom, aname, interactive, crl, |identity, peer, uname| {
        crate::check_groups(identity.groups_mask, required_groups).and_then(|_| {
            crate::derive_user(
                identity.principal_uid,
                identity.cert_flags,
                peer.name.as_deref(),
                uname,
                interactive,
            )
        })
    })
}

/// The server with its own gate: after the CRL checks, `gate` sees the
/// grant factotum signed, factotum's authinfo and the client's claimed name,
/// and answers the session user or a refusal before Message 2 leaves.
pub fn server_with<S, F, G>(
    stream: &mut S,
    factotum: &mut F,
    dom: &str,
    aname: &str,
    interactive: bool,
    crl: Option<&crate::LiveCrl>,
    gate: G,
) -> Result<ServerOutcome, String>
where
    S: Read + Write + ?Sized,
    F: FactotumRpc,
    G: FnOnce(
        &AuthenticatedClientIdentity,
        &crate::ninep::FactotumPeer,
        &str,
    ) -> Result<String, String>,
{
    let mut t = Blake3::new();
    let mut magic = [0u8; 8];
    read_exact(stream, &mut magic, &mut t)?;
    let chained = &magic == MAGIC_CHAINED;
    if !chained && &magic != MAGIC {
        return Err("not a mesh hello".into());
    }
    let asked = get_str(stream, &mut t)?;
    let uname = get_str(stream, &mut t)?;
    let len = if chained {
        let mut len = [0u8; 2];
        read_exact(stream, &mut len, &mut t)?;
        usize::from(u16::from_le_bytes(len))
    } else {
        MSG1_LEN
    };
    if !(MSG1_LEN..=MSG1_MAX_LEN).contains(&len) {
        return Err("malformed Message 1 length".into());
    }
    let mut msg1 = vec![0u8; len];
    read_exact(stream, &mut msg1, &mut t)?;
    let refuse = |stream: &mut S, t: &mut Blake3, why: String| -> String {
        let mut out = vec![1u8];
        let short = if why.len() > MAX_STR { "refused".to_string() } else { why.clone() };
        let _ = put_str(&mut out, &short);
        let _ = send(stream, &out, t);
        why
    };
    if asked != aname {
        return Err(refuse(stream, &mut t, format!("no service {asked}")));
    }
    if let Some(Err(e)) = crl.map(|c| c.admit_new()) {
        return Err(refuse(stream, &mut t, e));
    }
    let granted = factotum
        .start_server_need(dom, interactive)
        .and_then(|_| factotum.write_msg1(&msg1))
        .and_then(|msg2| factotum.read_done().map(|done| (msg2, done)))
        .and_then(|(msg2, done)| factotum.peer().map(|peer| (msg2, done, peer)));
    let (msg2, (mut session_secret, identity), peer) = match granted {
        Ok(g) => g,
        Err(e) => return Err(refuse(stream, &mut t, e)),
    };
    let user = crate::check_grant(crl, &identity).and_then(|_| gate(&identity, &peer, &uname));
    let uname = match user {
        Ok(u) => u,
        Err(e) => {
            session_secret.fill(0);
            core::hint::black_box(&session_secret);
            return Err(refuse(stream, &mut t, e));
        }
    };
    let mut reply = vec![0u8];
    reply.extend_from_slice(&msg2);
    send(stream, &reply, &mut t)?;
    Ok(ServerOutcome { uname, session_secret, identity, peer, h0: t.finalize() })
}
