use super::*;
use r9_identity_transport::{Framed, Kind, MAX_MSG2, Rpc, fragment};

pub(crate) fn finish_certified(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo>,
    agent: Rpc<impl FnMut(&[u8]) -> core::result::Result<Vec<u8>, alloc::string::String>>,
    profile: &str,
    user: &[u8],
) -> Result<Arc<Mnt>> {
    let Negotiated::Aead(handoff) = Mnt::negotiate_dialect(io_r, io_w, 0, Dialect::Aead)? else {
        return Err("mesh: certified dialect refused");
    };
    let msize = handoff.msize;
    if msize < 256 || rversion_epoch(&handoff.rversion)? == 0 {
        return Err("mesh: invalid certified version");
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
    let auth = Msg::Tauth { afid: AFID, uname: user.to_vec(), aname: Vec::new() };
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
    let secret = crypto::key::Key::from_bytes(done[..32].try_into().unwrap());
    let cap = zeroize::Zeroizing::new(done[32..64].try_into().unwrap());
    Ok(wrap_sealed(handshake.finish(secret), None, Some(cap), r, w, msize))
}
