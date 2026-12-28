//! The authenticated `9P2000.aead` edge: meshsession's canonical raw
//! responder, the sealed duplex, and the verified grant bound into
//! [`crate::handler::FossilHandler`].

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crypto::identity::{CertificateRef, Domain};
use meshsession::segmented::{Exchange, user_result};

use crate::handler::AuthenticatedPeer;

/// The default largest 9P frame for one sealed session.
pub const DEFAULT_MSIZE: u32 = 65_536;

/// What a sealed file-server listener enforces before any 9P request.
pub struct AeadConfig {
    pub domain: String,
    pub aname: String,
    pub max_msize: u32,
    pub expected_peers: Vec<[u8; 16]>,
    pub crl: Option<Arc<meshsession::LiveCrl>>,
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

/// One accepted canonical sealed session.
pub struct AeadSession {
    identity: meshsession::AuthenticatedClientIdentity,
    uname: String,
    secret: [u8; 32],
    h0: [u8; 32],
    msize: u32,
}

/// Run the canonical raw forged-identity responder and return the sealed
/// session, enforcing the configured domain, service aname, current CRL and
/// expected peers.
pub fn accept_session<S: Read + Write, R: meshsession::RpcLine>(
    conn: &mut S,
    rpc: R,
    config: &AeadConfig,
) -> Result<AeadSession, String> {
    if config.domain.is_empty() {
        return Err("Eperm: auth domain is required".into());
    }
    if config.aname.is_empty() {
        return Err("Eperm: service aname is required".into());
    }
    if config.crl.is_none() {
        return Err("Eperm: current CRL is required for the sealed file service".into());
    }
    let rpc = meshsession::line_rpc(rpc, 4096).map_err(str::to_string)?;
    let profile = meshsession::segmented::terminal::profile("fossil")?;
    let domain = Domain::from_name(&config.domain);
    let aname = config.aname.clone();
    let expected_peers = config.expected_peers.clone();
    let crl = config.crl.clone();
    let max_msize = config.max_msize.max(16_384).min(DEFAULT_MSIZE);
    let stop = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut session, h0) = Exchange::new(conn, deadline, &stop).raw_server(
        move |got_aname, uname, msg1| {
            if got_aname != aname {
                return Err("wrong service".into());
            }
            meshsession::segmented::stream::validate_user(uname)?;
            let (msg2, done) = rpc.server(&profile, msg1)?;
            let result = user_result(&done).map_err(str::to_string)?;
            if result.identity.serving_domain != domain {
                return Err("Eperm: serving domain does not match".into());
            }
            let peer = result.identity.peer_node_id.0;
            if !expected_peers.is_empty() && !expected_peers.contains(&peer) {
                return Err("Eperm: authenticated peer node is not expected".into());
            }
            if let Some(crl) = &crl {
                let identity = meshsession::MeshIdentity::from(&result.identity);
                crl.check(&identity)?;
            }
            let identity = result.identity.clone();
            let secret = *result.session_secret;
            Ok((
                msg2,
                AeadSession {
                    identity,
                    uname: uname.to_owned(),
                    secret,
                    h0: [0u8; 32],
                    msize: max_msize,
                },
            ))
        },
    )?;
    session.h0 = h0;
    Ok(session)
}

/// The grant a sealed session binds into the Fossil handler.
pub fn authenticated_peer(session: &AeadSession) -> AuthenticatedPeer {
    AuthenticatedPeer {
        uid: session
            .identity
            .uid
            .expect("canonical user_result requires a user credential"),
        granted_groups: session.identity.effective.clone(),
        leaf: CertificateRef {
            domain: session.identity.domain,
            issuer_id: session.identity.issuer_id,
            serial: session.identity.serial,
        },
        uname: session.uname.clone(),
    }
}

/// Serve every subsequent 9P request over the sealed stream with the
/// negotiated msize and the live-CRL request guard.
pub fn serve_sealed<R: Read, W: Write, H: r9_9p::Handler>(
    session: AeadSession,
    reader: R,
    writer: W,
    handler: &mut H,
    crl: Option<Arc<meshsession::LiveCrl>>,
) -> io::Result<()> {
    let msize = session.msize;
    let mut stream = meshsession::sealed::SealedStream::new(
        meshsession::Role::Server,
        &session.secret,
        &session.h0,
        msize,
        reader,
        writer,
    );
    if let Some(crl) = crl {
        let identity = meshsession::MeshIdentity::from(&session.identity);
        stream = stream.guarded(meshsession::revocation_guard(crl, &identity));
    }
    let mut duplex = stream.into_duplex();
    r9_9p::serve_with_msize(&mut duplex, handler, msize)
}
