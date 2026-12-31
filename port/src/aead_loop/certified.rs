use super::*;
use crate::features::{
    FeatureMask, FeaturePolicy, FeaturePolicyError, FEAT_MULTIPATH, certified_client_policy,
    validate_certified_multipath,
};
use r9_identity_transport::{Framed, Kind, MAX_MSG2, Rpc, fragment};

pub(crate) struct CompletedCertified {
    pub session: Session,
    pub cap_token: [u8; 32],
    pub peer_node: [u8; 16],
    pub epoch: u16,
    pub features: FeatureMask,
    pub datagram_mesh: bool,
    pub msize: u32,
    pub raw_r: Box<dyn MntIo>,
    pub raw_w: Box<dyn MntIo>,
    pub user: Vec<u8>,
}

/// Explicit certified client policy, transport and authenticated route inputs.
/// Default is the legacy fenced-writes-only reliable-ordered certified mount.
#[derive(Clone, Debug, Default)]
pub(crate) struct CertifiedClientOptions {
    /// Require FEAT_MULTIPATH and its full dependency closure.
    pub require_multipath: bool,
    /// Explicitly select datagram transport semantics and offer the full
    /// certified feature closure.  Legacy/TCP certified mounts leave this off.
    pub datagram_capable: bool,
    /// Authenticated local node identity used to validate route headers.
    pub local_node: [u8; 16],
    /// Authenticated peer endpoints for the fixed four-route table.
    pub endpoints: Vec<Endpoint>,
}

impl CertifiedClientOptions {
    pub(crate) fn legacy() -> CertifiedClientOptions {
        CertifiedClientOptions::default()
    }

    #[allow(dead_code)]
    pub(crate) fn datagram(
        local_node: [u8; 16],
        endpoints: &[Endpoint],
        require_multipath: bool,
    ) -> CertifiedClientOptions {
        CertifiedClientOptions {
            require_multipath,
            datagram_capable: true,
            local_node,
            endpoints: endpoints.to_vec(),
        }
    }

    pub(crate) fn policy(&self) -> core::result::Result<FeaturePolicy, FeaturePolicyError> {
        certified_client_policy(self.require_multipath, self.datagram_capable)
    }

    pub(crate) fn transport(&self, msize: u32) -> TransportConfig {
        if self.datagram_capable {
            TransportConfig::datagram(msize)
        } else {
            TransportConfig::legacy(msize)
        }
    }

    pub(crate) fn routes_configured(&self) -> bool {
        self.local_node != [0u8; 16] && !self.endpoints.is_empty()
    }
}

fn policy_error(error: FeaturePolicyError) -> &'static str {
    match error {
        FeaturePolicyError::UnknownRequired(_) => "mesh: unknown feature bit in certified policy",
        FeaturePolicyError::RequiredNotOffered(_) => "mesh: required feature not offered",
        FeaturePolicyError::RequiredMissing(_) => "mesh: required feature missing",
    }
}

pub(crate) fn multipath_error(error: FeaturePolicyError) -> &'static str {
    match error {
        FeaturePolicyError::RequiredMissing(missing) if missing & FEAT_MULTIPATH != 0 => {
            "mesh: certified multipath requires negotiated features and authenticated routes"
        }
        FeaturePolicyError::RequiredNotOffered(missing) if missing & FEAT_MULTIPATH != 0 => {
            "mesh: certified multipath requires explicit datagram transport"
        }
        other => policy_error(other),
    }
}

fn mapped_user_ok(user: &[u8]) -> bool {
    !user.is_empty()
        && !matches!(user, b"none" | b"root" | b"." | b"..")
        && !user.contains(&b'/')
        && !user.contains(&0)
}

pub(crate) fn complete_certified_with_options(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo>,
    agent: Rpc<impl FnMut(&[u8]) -> core::result::Result<Vec<u8>, alloc::string::String>>,
    profile: &str,
    user: &[u8],
    offer: u32,
    options: &CertifiedClientOptions,
) -> Result<CompletedCertified> {
    let policy = options.policy().map_err(policy_error)?;
    policy.validate().map_err(policy_error)?;
    let Negotiated::Aead(handoff) =
        Mnt::negotiate_dialect_with_policy(io_r, io_w, offer, Dialect::Aead, policy)?
    else {
        return Err("mesh: certified dialect refused");
    };
    let msize = handoff.msize;
    let features = handoff.negotiated_features();
    let epoch = rversion_epoch(&handoff.rversion)?;
    if msize < 256 || epoch == 0 {
        return Err("mesh: invalid certified version");
    }
    let datagram_mesh = options.datagram_capable;
    let routes_ready = options.routes_configured();
    validate_certified_multipath(features, datagram_mesh, routes_ready, options.require_multipath)
        .map_err(multipath_error)?;
    let mut config = options.transport(msize);
    config.features = features;
    config.validate().map_err(|_| "mesh: invalid certified transport")?;
    // An empty user asks for the canonical current mapped user; there is no
    // hardcoded default identity.
    let user = if user.is_empty() {
        crate::devcons::current_user()?
    } else {
        user.to_vec()
    };
    if !mapped_user_ok(&user) {
        return Err("mesh: invalid mapped user");
    }
    let (mut handshake, mut r, mut w) = handoff.into_handshake(Role::Client, config);
    handshake.set_features(features);
    let (pending, first) = agent.client(profile).map_err(|_| "mesh: protected client refused")?;
    let mut tag = 0u16;
    let mut step = |typ: u8, msg: Msg| {
        tag = tag.wrapping_add(1);
        if tag == u16::MAX {
            tag = 0;
        }
        let frame = plain_frame(typ, tag, &encoded_body(&msg)?);
        let bytes = plain_step(&mut *w, &mut *r, &mut handshake, &frame, typ + 1, msize)?;
        msg::decode_body(typ + 1, &bytes[7..])
    };
    let auth = Msg::Tauth { afid: AFID, uname: user.clone(), aname: Vec::new() };
    if !matches!(step(wire::TAUTH, auth)?, Msg::Rauth { .. }) {
        return Err("mesh: expected Rauth");
    }
    let mut sent = 0;
    while sent < 4 + first.len() {
        let data = fragment(Kind::Msg1, &first, sent, msize as usize - 23)?;
        let n = data.len();
        let write = Msg::Twrite { fid: AFID, offset: sent as u64, data };
        match step(wire::TWRITE, write)? {
            Msg::Rwrite { count } if (1..=n).contains(&(count as usize)) => sent += count as usize,
            _ => return Err("mesh: invalid auth acknowledgement"),
        }
    }
    let mut reply = Framed::new(Kind::Msg2);
    let second = loop {
        let at = reply.offset();
        let count = (msize - 11).min((4 + MAX_MSG2 - at) as u32);
        let read = Msg::Tread { fid: AFID, offset: at as u64, count };
        let Msg::Rread { data } = step(wire::TREAD, read)? else {
            return Err("mesh: expected Rread");
        };
        if data.len() > count as usize {
            return Err("mesh: excessive auth data");
        }
        if let Some(body) = reply.push(at, &data)? {
            break body;
        }
    };
    let done = pending.finish(&second).map_err(|_| "mesh: protected client refused peer")?;
    done.expect(Kind::ClientDone)?;
    if done[..32] == [0; 32] || done[32..64] == [0; 32] || done[64..80] == [0; 16] {
        return Err("mesh: invalid protected result");
    }
    let secret = Key::from_bytes(done[..32].try_into().unwrap());
    let cap_token: [u8; 32] = done[32..64].try_into().unwrap();
    let peer_node: [u8; 16] = done[64..80].try_into().unwrap();
    let session = handshake.finish_checked(secret)?;
    Ok(CompletedCertified {
        session,
        cap_token,
        peer_node,
        epoch,
        features,
        datagram_mesh,
        msize,
        raw_r: r,
        raw_w: w,
        user,
    })
}

pub(crate) fn complete_certified(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo>,
    agent: Rpc<impl FnMut(&[u8]) -> core::result::Result<Vec<u8>, alloc::string::String>>,
    profile: &str,
    user: &[u8],
    offer: u32,
) -> Result<CompletedCertified> {
    let options = CertifiedClientOptions::legacy();
    complete_certified_with_options(io_r, io_w, agent, profile, user, offer, &options)
}

pub(crate) fn install_certified_routes(
    mnt: &Mnt,
    peer_node: [u8; 16],
    options: &CertifiedClientOptions,
) -> bool {
    if !options.routes_configured() {
        return false;
    }
    mnt.enable_multipath_routes(options.local_node, peer_node, &options.endpoints)
}

pub(crate) fn finish_certified_with_options(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo>,
    agent: Rpc<impl FnMut(&[u8]) -> core::result::Result<Vec<u8>, alloc::string::String>>,
    profile: &str,
    user: &[u8],
    exchange: Option<Box<dyn FactotumRpcChan>>,
    options: &CertifiedClientOptions,
) -> Result<Arc<Mnt>> {
    let done = complete_certified_with_options(io_r, io_w, agent, profile, user, 0, options)?;
    let cap = zeroize::Zeroizing::new(done.cap_token);
    let mnt = wrap_sealed_with_features(
        done.session,
        exchange,
        Some(cap),
        done.raw_r,
        done.raw_w,
        done.msize,
        done.features,
    );
    mnt.set_ras_peer_node(Some(done.peer_node));
    mnt.set_ras_subscription_epoch(done.epoch);
    mnt.set_session_user(&done.user)?;
    let routes_installed = install_certified_routes(&mnt, done.peer_node, options);
    let validated = validate_certified_multipath(
        done.features,
        done.datagram_mesh,
        routes_installed,
        options.require_multipath,
    )
    .map_err(multipath_error)?;
    if validated & FEAT_MULTIPATH != 0 {
        crate::println!(
            "mesh: multipath offer=0x{:x} routes={}",
            done.features,
            mnt.route_infos().len()
        );
    }
    Ok(mnt)
}

pub(crate) fn finish_certified(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo>,
    agent: Rpc<impl FnMut(&[u8]) -> core::result::Result<Vec<u8>, alloc::string::String>>,
    profile: &str,
    user: &[u8],
    exchange: Option<Box<dyn FactotumRpcChan>>,
) -> Result<Arc<Mnt>> {
    let options = CertifiedClientOptions::legacy();
    finish_certified_with_options(io_r, io_w, agent, profile, user, exchange, &options)
}
