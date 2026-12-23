use super::*;
use r9_identity_transport::{Body, Framed, Kind, fragment};

pub(super) enum Step {
    Version,
    Reply(Vec<u8>),
    Finish(Vec<u8>),
}

enum Phase {
    Version,
    Auth,
    Write(u32, Framed),
    Read(u32, Body, usize),
    Closed,
}

pub(super) struct Auth {
    user: Vec<u8>,
    phase: Phase,
}

impl Auth {
    pub(super) fn new(user: &[u8]) -> Self {
        Self { user: user.to_vec(), phase: Phase::Version }
    }

    pub(super) fn step(
        &mut self,
        packet: &[u8],
        msize: u32,
        rpc: &mut dyn FactotumRpcChan,
    ) -> core::result::Result<Step, MntAuthError> {
        use MntAuthError::Protocol;
        let phase = core::mem::replace(&mut self.phase, Phase::Closed);
        if packet.len() > msize as usize || packet[..4] != (packet.len() as u32).to_le_bytes() {
            return Err(Protocol);
        }
        let tag = u16::from_le_bytes([packet[5], packet[6]]);
        let request = msg::decode_body(packet[4], &packet[7..]).map_err(|_| Protocol)?;
        if (tag == u16::MAX) != matches!(phase, Phase::Version) {
            return Err(Protocol);
        }
        let (typ, response) = match (phase, request) {
            (Phase::Version, Msg::Tversion { version, msize, .. })
                if version == crate::chan::VERSION_AEAD && msize >= 256 =>
            {
                self.phase = Phase::Auth;
                return Ok(Step::Version);
            }
            (Phase::Auth, Msg::Tauth { afid, uname, aname })
                if afid != u32::MAX && uname == self.user && aname.is_empty() =>
            {
                self.phase = Phase::Write(afid, Framed::new(Kind::Msg1));
                (wire::RAUTH, Msg::Rauth { aqid: Qid { path: 0, vers: 0, typ: 0 } })
            }
            (Phase::Write(afid, mut frame), Msg::Twrite { fid, offset, data })
                if fid == afid && offset == frame.offset() as u64 =>
            {
                self.phase = match frame.push(frame.offset(), &data).map_err(|_| Protocol)? {
                    Some(first) => {
                        let reply =
                            Body::new(Kind::Msg2, rpc.exchange(&first)?).map_err(|_| Protocol)?;
                        Phase::Read(afid, reply, 0)
                    }
                    None => Phase::Write(afid, frame),
                };
                (wire::RWRITE, Msg::Rwrite { count: data.len() as u32 })
            }
            (Phase::Read(afid, reply, sent), Msg::Tread { fid, offset, count })
                if fid == afid && offset == sent as u64 && count != 0 =>
            {
                let limit = count.min(msize.checked_sub(11).ok_or(Protocol)?) as usize;
                let data = fragment(Kind::Msg2, &reply, sent, limit).map_err(|_| Protocol)?;
                let next = sent + data.len();
                if next == 4 + reply.len() {
                    return Ok(Step::Finish(data));
                }
                self.phase = Phase::Read(afid, reply, next);
                (wire::RREAD, Msg::Rread { data })
            }
            _ => return Err(Protocol),
        };
        Ok(Step::Reply(plain_frame(typ, tag, &msg_body(&response)?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::key::Key;

    struct Agent(usize);

    impl FactotumRpcChan for Agent {
        fn rpc(&mut self, _: &[u8]) -> Result<Vec<u8>, MntAuthError> {
            unreachable!()
        }
        fn session_secret(&mut self) -> Result<Key, MntAuthError> {
            unreachable!()
        }
        fn exchange(&mut self, bytes: &[u8]) -> Result<Vec<u8>, MntAuthError> {
            self.0 += 1;
            assert_eq!(bytes, &[17; 10000]);
            Ok(vec![29; 9000])
        }
    }

    fn packet(op: u8, tag: u16, body: Msg) -> Vec<u8> {
        plain_frame(op, tag, &msg_body(&body).unwrap())
    }

    fn start(rpc: &mut Agent) -> Auth {
        let mut state = Auth::new(b"ada");
        let version = packet(
            wire::TVERSION,
            u16::MAX,
            Msg::Tversion { msize: 1024, version: crate::chan::VERSION_AEAD.to_vec(), feature_mask: None },
        );
        assert!(matches!(state.step(&version, 1024, rpc), Ok(Step::Version)));
        let auth =
            packet(wire::TAUTH, 1, Msg::Tauth { afid: 7, uname: b"ada".to_vec(), aname: vec![] });
        assert!(matches!(state.step(&auth, 1024, rpc), Ok(Step::Reply(_))));
        state
    }

    #[test]
    fn split_prefix_and_short_reads_commit_only_once() {
        let mut rpc = Agent(0);
        let mut state = start(&mut rpc);
        let mut sent = 0;
        while sent < 10004 {
            let data =
                fragment(Kind::Msg1, &[17; 10000], sent, if sent < 4 { 1 } else { 997 }).unwrap();
            let n = data.len();
            let write = packet(wire::TWRITE, 2, Msg::Twrite { fid: 7, offset: sent as u64, data });
            assert!(matches!(state.step(&write, 1024, &mut rpc), Ok(Step::Reply(_))));
            sent += n;
            assert_eq!(rpc.0, usize::from(sent == 10004));
        }
        let mut data = vec![];
        loop {
            let read = packet(
                wire::TREAD,
                3,
                Msg::Tread { fid: 7, offset: data.len() as u64, count: 301 },
            );
            match state.step(&read, 1024, &mut rpc).unwrap() {
                Step::Reply(reply) => {
                    let Msg::Rread { data: chunk } =
                        msg::decode_body(reply[4], &reply[7..]).unwrap()
                    else {
                        panic!()
                    };
                    assert_eq!(chunk.len(), 301);
                    data.extend_from_slice(&chunk);
                }
                Step::Finish(chunk) => {
                    data.extend_from_slice(&chunk);
                    assert!(state.step(&read, 1024, &mut rpc).is_err());
                    break;
                }
                _ => panic!(),
            }
        }
        assert_eq!(&data[..4], &9000u32.to_le_bytes());
        assert_eq!(&data[4..], &[29; 9000]);
    }

    #[test]
    fn auth_accepts_legacy_and_feature_aware_tversion() {
        let mut rpc = Agent(0);
        for feature_mask in [None, Some(0x3)] {
            let mut state = Auth::new(b"ada");
            let version = packet(
                wire::TVERSION,
                u16::MAX,
                Msg::Tversion {
                    msize: 1024,
                    version: crate::chan::VERSION_AEAD.to_vec(),
                    feature_mask,
                },
            );
            assert!(
                matches!(state.step(&version, 1024, &mut rpc), Ok(Step::Version)),
                "segmented auth accepts Tversion tail {feature_mask:?}"
            );
        }
    }

    #[test]
    fn bad_fid_offset_and_early_read_close_the_exchange() {
        let mut rpc = Agent(0);
        for invalid in [
            packet(wire::TWRITE, 2, Msg::Twrite { fid: 8, offset: 0, data: vec![1] }),
            packet(wire::TWRITE, 2, Msg::Twrite { fid: 7, offset: 1, data: vec![1] }),
            packet(wire::TREAD, 2, Msg::Tread { fid: 7, offset: 0, count: 1 }),
        ] {
            let mut state = start(&mut rpc);
            assert!(state.step(&invalid, 1024, &mut rpc).is_err());
            let valid = packet(wire::TWRITE, 2, Msg::Twrite { fid: 7, offset: 0, data: vec![1] });
            assert!(state.step(&valid, 1024, &mut rpc).is_err());
            assert_eq!(rpc.0, 0);
        }
    }
}
