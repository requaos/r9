use super::*;
use crate::features::{FEAT_BURST_FENCED_WRITES, FeaturePolicy};
use r9_identity_transport::{Framed, Kind, MAX_MSG2, Rpc, fragment};

pub(crate) struct CompletedCertified {
    pub session: Session,
    pub cap_token: [u8; 32],
    pub peer_node: [u8; 16],
    pub epoch: u16,
    pub features: FeatureMask,
    pub msize: u32,
    pub raw_r: Box<dyn MntIo>,
    pub raw_w: Box<dyn MntIo>,
    pub user: Vec<u8>,
}

fn mapped_user_ok(user: &[u8]) -> bool {
    !user.is_empty()
        && !matches!(user, b"none" | b"root" | b"." | b"..")
        && !user.contains(&b'/')
        && !user.contains(&0)
}

pub(crate) fn complete_certified(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo>,
    agent: Rpc<impl FnMut(&[u8]) -> core::result::Result<Vec<u8>, alloc::string::String>>,
    profile: &str,
    user: &[u8],
    offer: u32,
) -> Result<CompletedCertified> {
    let policy = FeaturePolicy {
        offer: FEAT_BURST_FENCED_WRITES,
        required: 0,
    };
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
    let (mut handshake, mut r, mut w) =
        handoff.into_handshake(Role::Client, TransportConfig::legacy(msize));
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
    let session = handshake.finish(secret);
    Ok(CompletedCertified {
        session,
        cap_token,
        peer_node,
        epoch,
        features,
        msize,
        raw_r: r,
        raw_w: w,
        user,
    })
}

pub(crate) fn finish_certified(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo>,
    agent: Rpc<impl FnMut(&[u8]) -> core::result::Result<Vec<u8>, alloc::string::String>>,
    profile: &str,
    user: &[u8],
    exchange: Option<Box<dyn FactotumRpcChan>>,
) -> Result<Arc<Mnt>> {
    let done = complete_certified(io_r, io_w, agent, profile, user, 0)?;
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
    Ok(mnt)
}
