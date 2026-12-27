//! The authenticated `9P2000.aead` edge: meshsession's Noise IK/factotum
//! responder, the sealed duplex, and the authenticated MeshCert grant bound
//! into [`crate::handler::FossilHandler`].

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::sync::Arc;

use meshsession::{
    Framing, LiveCrl, MeshSession, Params, Role, RpcLine, check_expected_peer, handshake_with,
    node_id_hex,
};

use crate::handler::AuthenticatedPeer;

/// The default largest 9P frame for one sealed session.
pub const DEFAULT_MSIZE: u32 = 65_536;

/// What a sealed file-server listener enforces before any 9P request.
pub struct AeadConfig {
    pub domain: String,
    pub aname: String,
    pub max_msize: u32,
    pub expected_peers: Vec<[u8; 16]>,
    pub crl: Option<Arc<LiveCrl>>,
}

impl AeadConfig {
    pub fn new(domain: impl Into<String>, aname: impl Into<String>) -> Self {
        Self {
            domain: domain.into(),
            aname: aname.into(),
            max_msize: DEFAULT_MSIZE,
            expected_peers: Vec::new(),
            crl: None,
        }
    }
}

/// Run the `9P2000.aead` responder and return the sealed session, enforcing
/// the configured domain, service aname, current CRL and expected peers.
pub fn accept_session<S: Read + Write, R: RpcLine>(
    conn: &mut S,
    rpc: R,
    config: &AeadConfig,
) -> Result<MeshSession, String> {
    if config.domain.is_empty() {
        return Err("Eperm: auth domain is required".into());
    }
    if config.aname.is_empty() {
        return Err("Eperm: service aname is required".into());
    }
    if config.crl.is_none() {
        return Err("Eperm: current CRL is required for the sealed file service".into());
    }
    let mut p = Params::new(&config.domain, &config.aname);
    p.framing = Framing::Ninep;
    p.max_msize = config.max_msize.max(16_384);
    p.crl = config.crl.as_deref();
    if config.expected_peers.len() == 1 {
        p.expected_peer_node = Some(config.expected_peers[0]);
    }
    let session = handshake_with(conn, rpc, Role::Server, &p)?;
    if session.identity.cert_flags & crypto::cert::CertFlags::USER == 0
        || session.identity.principal_uid == 0
        || session.identity.principal_uid == r9_rbac::ANON_UID
    {
        return Err("Eperm: sealed file service needs a user certificate".into());
    }
    if !config.expected_peers.is_empty()
        && !config.expected_peers.contains(&session.identity.peer_node_id)
    {
        return Err(format!(
            "Eperm: authenticated peer node {} is not an expected peer",
            node_id_hex(&session.identity.peer_node_id)
        ));
    }
    check_expected_peer(&session.identity.peer_node_id, p.expected_peer_node)?;
    Ok(session)
}

/// The grant a sealed session binds into the Fossil handler.
pub fn authenticated_peer(session: &MeshSession) -> AuthenticatedPeer {
    AuthenticatedPeer {
        principal_uid: session.identity.principal_uid,
        groups_mask: session.identity.groups_mask,
        leaf_serial: session.identity.leaf_serial,
        uname: session.identity.uname.clone(),
        cert_flags: session.identity.cert_flags,
    }
}

/// Serve every subsequent 9P request over the sealed stream with the
/// handshake's negotiated msize and the live-CRL request guard.
pub fn serve_sealed<R: Read, W: Write, H: r9_9p::Handler>(
    session: MeshSession,
    reader: R,
    writer: W,
    handler: &mut H,
    crl: Option<Arc<LiveCrl>>,
) -> io::Result<()> {
    let msize = session.msize;
    let identity = session.identity.clone();
    let mut duplex = session.sealed_duplex(reader, writer);
    if let Some(crl) = crl {
        duplex = duplex.guarded(meshsession::revocation_guard(crl, &identity));
    }
    r9_9p::serve_with_msize(&mut duplex, handler, msize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct NoFactotum;

    impl RpcLine for NoFactotum {
        fn rpc(&mut self, _line: &[u8]) -> Result<Vec<u8>, String> {
            Err("factotum must not be reached for cleartext 9P2000".into())
        }
    }

    fn stale_crl() -> Arc<LiveCrl> {
        use crypto::cert::InlineAuthorityDir;
        let dir = std::env::temp_dir().join(format!(
            "fossilsrv-aead-missing-crl-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&dir);
        Arc::new(LiveCrl::open(
            dir,
            "lab.r9",
            InlineAuthorityDir {
                root_kid: 1,
                root_ed25519_pub: [0u8; 32],
                delegated: None,
            },
        ))
    }

    #[test]
    fn cleartext_9p2000_is_refused_before_any_sealed_request() {
        let plain = r9_9p::Msg::Tversion {
            tag: r9_9p::NOTAG,
            msize: 8192,
            version: r9_9p::VERSION.to_vec(),
        }
        .to_vec()
        .unwrap();
        let mut conn = Cursor::new(plain);
        let mut config = AeadConfig::new("lab.r9", "fossil");
        config.crl = Some(stale_crl());
        let err = accept_session(&mut conn, NoFactotum, &config).err().expect("refused");
        assert!(err.contains("9P2000.aead"), "{err}");
        let mut rest = Vec::new();
        conn.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "no plain 9P reply may be sent");
    }

    #[test]
    fn a_sealed_service_requires_a_current_crl() {
        let mut conn = Cursor::new(Vec::new());
        let err = accept_session(&mut conn, NoFactotum, &AeadConfig::new("lab.r9", "fossil"))
            .err()
            .expect("refused");
        assert!(err.contains("current CRL"), "{err}");
    }

    #[test]
    fn config_requires_domain_and_aname() {
        let mut conn = Cursor::new(Vec::new());
        assert!(accept_session(&mut conn, NoFactotum, &AeadConfig::new("", "fossil")).is_err());
        assert!(accept_session(&mut conn, NoFactotum, &AeadConfig::new("lab.r9", "")).is_err());
    }
}
