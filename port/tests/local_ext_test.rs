//! Local unsealed extended dialect pins for `devmnt`: TLV volatility,
//! stream-marked reads, Tcompound stat and Tlease_revoke callbacks.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use port::Result;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts, QidVolatility};
use port::chan::wire;
use port::devmnt::{Mnt, MntIo, VERSION_AEAD_LOCAL};

fn classic_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn ext_frame(typ: u8, tag: u16, exts: &Exts, body: &[u8]) -> Vec<u8> {
    let mut tlvs = Vec::new();
    tlv::encode(exts, &mut tlvs);
    let size = 28 + tlvs.len() + body.len();
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.push(if body.is_empty() { 0 } else { wire::FrameFlags::HAS_PAYLOAD });
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&exts.mask().to_le_bytes());
    out.extend_from_slice(&(tlvs.len() as u16).to_le_bytes());
    out.extend_from_slice(&tlvs);
    out.extend_from_slice(body);
    out
}

#[derive(Default)]
struct State {
    outq: VecDeque<u8>,
    extended: bool,
    fids: HashMap<u32, u64>,
    acked: Vec<(u64, u64, u8)>,
    requests: Vec<(u8, u16)>,
    compound_obinary: bool,
    compound_soft_mount: bool,
    compound_deadline_ns: Option<u64>,
    callback_sent: bool,
    answer_extended: bool,
}

impl State {
    fn push(&mut self, frame: Vec<u8>) {
        self.outq.extend(frame);
    }

    fn qid(path: u64) -> port::dat::Qid {
        port::dat::Qid { path, vers: 0, typ: if path == 1 { 0x80 } else { 0 } }
    }

    fn handle(&mut self, frame: &[u8]) -> Result<()> {
        if !self.extended {
            let typ = frame[4];
            let tag = u16::from_le_bytes([frame[5], frame[6]]);
            self.requests.push((typ, tag));
            let message = msg::decode_body(typ, &frame[7..])?;
            let Msg::Tversion { msize, version, .. } = message else {
                return Err("test: expected Tversion");
            };
            let answer_msize = msize.min(8192);
            let answer_version = if version == VERSION_AEAD_LOCAL && self.answer_extended {
                self.extended = true;
                VERSION_AEAD_LOCAL.to_vec()
            } else {
                b"9P2000".to_vec()
            };
            let mut body = Vec::new();
            msg::encode_body(&Msg::Rversion { msize: answer_msize, version: answer_version, epoch: None, feature_mask: None }, &mut body)?;
            self.push(classic_frame(wire::RVERSION, tag, &body));
            return Ok(());
        }
        let header = wire::Header::decode(frame[..28].try_into().unwrap());
        let ext_len = header.ext_len as usize;
        let body = &frame[28 + ext_len..header.size as usize];
        let exts = tlv::parse(header.ext_mask, &frame[28..28 + ext_len])?;
        if header.typ == wire::TCOMPOUND {
            self.compound_obinary = exts.obinary;
            self.compound_soft_mount =
                header.flags & wire::FrameFlags::SOFT_MOUNT != 0;
            self.compound_deadline_ns = exts.deadline;
        }
        let tag = header.tag;
        self.requests.push((header.typ, tag));
        let message = msg::decode_body(header.typ, body)?;
        let reply = |typ: u8, tag: u16, exts: &Exts, reply: &Msg| -> Result<Vec<u8>> {
            let mut body = Vec::new();
            msg::encode_body(reply, &mut body)?;
            Ok(ext_frame(typ, tag, exts, &body))
        };
        match message {
            Msg::Tattach { fid, .. } => {
                self.fids.insert(fid, 1);
                let exts = Exts {
                    qid_volatility: Some(QidVolatility { class: 0x40, lease_gen: 1, granted_mode: 0 }),
                    ..Exts::default()
                };
                self.push(reply(
                    wire::RATTACH,
                    tag,
                    &exts,
                    &Msg::Rattach { qid: Self::qid(1) },
                )?);
            }
            Msg::Twalk { fid, newfid, wname, .. } => {
                let base = *self.fids.get(&fid).ok_or("test: bad fid")?;
                let path = if wname.is_empty() {
                    base
                } else {
                    match wname[0].as_slice() {
                        b"cfg" => 2,
                        b"mouse" => 3,
                        b"audio" => 4,
                        _ => {
                            let mut b = Vec::new();
                            msg::encode_body(&Msg::Rerror { ename: b"file not found".to_vec() }, &mut b)?;
                            self.push(ext_frame(wire::RERROR, tag, &Exts::default(), &b));
                            return Ok(());
                        }
                    }
                };
                self.fids.insert(newfid, path);
                let class = if path == 3 || path == 4 { 0x80 } else { 0x40 };
                let exts = Exts {
                    qid_volatility: Some(QidVolatility { class, lease_gen: 1, granted_mode: 0 }),
                    ..Exts::default()
                };
                let qids = if wname.is_empty() { Vec::new() } else { vec![Self::qid(path)] };
                self.push(reply(
                    wire::RWALK,
                    tag,
                    &exts,
                    &Msg::Rwalk { wqid: qids },
                )?);
            }
            Msg::Topen { fid, mode } => {
                let path = *self.fids.get(&fid).ok_or("test: bad fid")?;
                let mut exts = Exts::default();
                if path == 3 || path == 4 {
                    exts.stream_prio = Some((2u32 << 30) | 8);
                    exts.qid_volatility =
                        Some(QidVolatility { class: 0x80, lease_gen: 0, granted_mode: 1 });
                } else {
                    let granted = if mode & 3 == 0 { 1 } else { 2 };
                    exts.qid_volatility =
                        Some(QidVolatility { class: 0x40, lease_gen: 1, granted_mode: granted });
                }
                self.push(reply(
                    wire::ROPEN,
                    tag,
                    &exts,
                    &Msg::Ropen { qid: Self::qid(path), iounit: 4096 },
                )?);
            }
            Msg::Tstat { .. } => {
                let mut b = Vec::new();
                msg::encode_body(&Msg::Rstat { stat: vec![0, 0] }, &mut b)?;
                self.push(ext_frame(wire::RSTAT, tag, &Exts::default(), &b));
            }
            Msg::Tcompound { num_ops, op_stream } => {
                let mut results = Vec::new();
                let mut rest = op_stream.as_slice();
                let mut completed = 0u16;
                let mut status = 0u16;
                for _ in 0..num_ops {
                    if rest.len() < 7 {
                        status = 22;
                        break;
                    }
                    let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
                    if size < 7 || size > rest.len() {
                        status = 22;
                        break;
                    }
                    let inner_typ = rest[4];
                    let inner_tag = u16::from_le_bytes([rest[5], rest[6]]);
                    let inner = msg::decode_body(inner_typ, &rest[7..size])?;
                    rest = &rest[size..];
                    match inner {
                        Msg::Tstat { .. } => {
                            let mut b = Vec::new();
                            msg::encode_body(&Msg::Rstat { stat: vec![0, 0] }, &mut b)?;
                            results.extend_from_slice(&classic_frame(wire::RSTAT, inner_tag, &b));
                            completed += 1;
                        }
                        Msg::Twalk { fid, newfid, wname, .. } => {
                            let base = *self.fids.get(&fid).ok_or("test: bad fid")?;
                            let path = if wname.is_empty() {
                                base
                            } else {
                                match wname[0].as_slice() {
                                    b"cfg" => 2,
                                    b"mouse" => 3,
                                    b"audio" => 4,
                                    _ => {
                                        status = 2;
                                        break;
                                    }
                                }
                            };
                            self.fids.insert(newfid, path);
                            let mut b = Vec::new();
                            let qids = if wname.is_empty() { Vec::new() } else { vec![Self::qid(path)] };
                            msg::encode_body(&Msg::Rwalk { wqid: qids }, &mut b)?;
                            results.extend_from_slice(&classic_frame(wire::RWALK, inner_tag, &b));
                            completed += 1;
                        }
                        Msg::Topen { fid, mode, .. } => {
                            let path = *self.fids.get(&fid).ok_or("test: bad fid")?;
                            let _ = mode;
                            let mut b = Vec::new();
                            msg::encode_body(
                                &Msg::Ropen { qid: Self::qid(path), iounit: 4096 },
                                &mut b,
                            )?;
                            results.extend_from_slice(&classic_frame(wire::ROPEN, inner_tag, &b));
                            completed += 1;
                        }
                        Msg::Tread { offset, count, .. } => {
                            let data = if offset == 0 && count >= 2 {
                                b"ok".to_vec()
                            } else {
                                Vec::new()
                            };
                            let mut b = Vec::new();
                            msg::encode_body(&Msg::Rread { data }, &mut b)?;
                            results.extend_from_slice(&classic_frame(wire::RREAD, inner_tag, &b));
                            completed += 1;
                        }
                        Msg::Tclunk { fid } => {
                            self.fids.remove(&fid);
                            results.extend_from_slice(&classic_frame(wire::RCLUNK, inner_tag, &[]));
                            completed += 1;
                        }
                        _ => {
                            status = 22;
                            break;
                        }
                    }
                }
                let mut body = Vec::new();
                let exts = Exts {
                    qid_volatility: Some(QidVolatility {
                        class: 0x80,
                        lease_gen: 1,
                        granted_mode: 0,
                    }),
                    ..Exts::default()
                };
                msg::encode_body(
                    &Msg::Rcompound {
                        num_completed: completed,
                        status,
                        result_stream: results,
                    },
                    &mut body,
                )?;
                self.push(ext_frame(wire::RCOMPOUND, tag, &exts, &body));
            }
            Msg::Tstream { stream_id, flags, offset, count, data, .. } => {
                let mut exts = Exts {
                    stream_prio: Some((2u32 << 30) | 8),
                    ..Exts::default()
                };
                let reply_msg = if flags & msg::STREAM_FIN != 0 {
                    exts.stream_prio = Some(2u32 << 30);
                    Msg::Rstream { stream_id, chunk_seq: offset, data: Vec::new() }
                } else if flags & msg::STREAM_CREDIT != 0 {
                    Msg::Rstream { stream_id, chunk_seq: offset, data: Vec::new() }
                } else if data.is_empty() {
                    let mut chunk = b"hi".to_vec();
                    chunk.truncate(count as usize);
                    exts.stream_prio = Some((2u32 << 30) | 6);
                    Msg::Rstream { stream_id, chunk_seq: offset + chunk.len() as u64, data: chunk }
                } else {
                    Msg::Rstream { stream_id, chunk_seq: offset + data.len() as u64, data: Vec::new() }
                };
                self.push(reply(wire::RSTREAM, tag, &exts, &reply_msg)?);
            }
            Msg::Tread { offset, count, .. } => {
                let data = if offset == 0 && count >= 2 { b"ok".to_vec() } else { Vec::new() };
                let mut b = Vec::new();
                msg::encode_body(&Msg::Rread { data }, &mut b)?;
                self.push(ext_frame(wire::RREAD, tag, &Exts::default(), &b));
            }
            Msg::Twrite { data, .. } => {
                let mut b = Vec::new();
                msg::encode_body(&Msg::Rwrite { count: data.len() as u32 }, &mut b)?;
                self.push(ext_frame(wire::RWRITE, tag, &Exts::default(), &b));
                if !self.callback_sent {
                    self.callback_sent = true;
                    let mut ranges = Vec::new();
                    ranges.extend_from_slice(&0u32.to_le_bytes());
                    ranges.extend_from_slice(&u32::MAX.to_le_bytes());
                    let revoke = Msg::TleaseRevoke {
                        qid_path: 2,
                        lease_gen: 2,
                        target_mode: 2,
                        num_blocks: 1,
                        block_ranges: ranges,
                    };
                    let mut rb = Vec::new();
                    msg::encode_body(&revoke, &mut rb)?;
                    self.push(ext_frame(wire::TLEASE_REVOKE, 0x8000, &Exts::default(), &rb));
                }
            }
            Msg::RleaseAck { qid_path, lease_gen, client_status, .. } => {
                self.acked.push((qid_path, lease_gen, client_status));
            }
            Msg::Tclunk { fid } => {
                self.fids.remove(&fid);
                self.push(reply(wire::RCLUNK, tag, &Exts::default(), &Msg::Rclunk)?);
            }
            other => panic!("test: unhandled {other:?}"),
        }
        Ok(())
    }
}

struct FakeHalf(Rc<RefCell<State>>);

impl MntIo for FakeHalf {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        self.0.borrow_mut().handle(buf)?;
        Ok(buf.len() as u64)
    }
    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        let mut state = self.0.borrow_mut();
        let n = state.outq.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = state.outq.pop_front().unwrap();
        }
        Ok(n as u64)
    }
}

fn split(state: Rc<RefCell<State>>) -> (Box<FakeHalf>, Box<FakeHalf>) {
    (Box::new(FakeHalf(state.clone())), Box::new(FakeHalf(state)))
}

#[test]
fn local_extended_session_uses_tlvs_streams_compound_stat_and_callbacks() {
    let state = Rc::new(RefCell::new(State { answer_extended: true, ..State::default() }));
    let (r, w) = split(state.clone());
    let mnt = Mnt::negotiate_local(r, w, 8192).expect("local extended negotiation");
    let (root, qid) = mnt.attach(b"glenda", b"").expect("attach");
    assert_eq!(qid.path, 1);
    let (cfg, _) = mnt.walk(root, b"cfg").expect("walk cfg");
    mnt.open(cfg, 2).expect("open cfg");
    assert_eq!(mnt.write(cfg, 0, b"abc").unwrap(), 3);
    let _ = mnt.stat(cfg).expect("compound stat");
    let _ = mnt.stat(cfg).expect("callback service");
    {
        let s = state.borrow();
        assert!(s.requests.iter().any(|(t, _)| *t == wire::TCOMPOUND));
        assert!(!s.acked.is_empty(), "Tlease_revoke was acknowledged");
        assert_eq_acked(&s.acked);
    }
    let (mouse, _) = mnt.walk(root, b"mouse").expect("walk mouse");
    mnt.open(mouse, 0).expect("open mouse");
    assert_eq!(mnt.read(mouse, 0, 4).expect("stream read"), b"hi");
    {
        let s = state.borrow();
        assert!(
            s.requests.iter().any(|(t, _)| *t == wire::TSTREAM),
            "the marked file used Tstream"
        );
        assert!(
            !s.requests.iter().any(|(t, fidtag)| *t == wire::TREAD && *fidtag != 0),
            "no plain Tread for the stream"
        );
    }
    let (audio, _) = mnt.walk(root, b"audio").expect("walk audio");
    mnt.open(audio, 1).expect("open audio");
    let mark = state.borrow().requests.len();
    assert_eq!(mnt.write(audio, 0, b"xyz").expect("stream write"), 3);
    {
        let s = state.borrow();
        let sent = &s.requests[mark..];
        assert!(sent.iter().any(|(t, _)| *t == wire::TSTREAM));
        assert!(!sent.iter().any(|(t, _)| *t == wire::TWRITE));
    }
    mnt.clunk(audio).expect("clunk audio");
    mnt.clunk(mouse).expect("clunk mouse");
    mnt.clunk(cfg).expect("clunk cfg");
    mnt.clunk(root).expect("clunk root");
}

fn assert_eq_acked(acked: &[(u64, u64, u8)]) {
    assert!(acked.iter().any(|(qid, lease_gen, status)| *qid == 2 && *lease_gen == 2 && *status == 0));
}

#[test]
fn local_extended_offer_falls_back_to_classic_9p2000() {
    let state = Rc::new(RefCell::new(State::default()));
    let (r, w) = split(state.clone());
    let _mnt = Mnt::negotiate_local(r, w, 8192).expect("classic fallback");
    assert!(!state.borrow().extended);
}


#[test]
fn compound_probe_read_carries_obinary_volatility_and_byte_counts() {
    use port::ras::OpenFormat;
    use port::devmnt::CompoundProbeRead;
    let state = Rc::new(RefCell::new(State { answer_extended: true, ..State::default() }));
    let (r, w) = split(state.clone());
    let mnt = Mnt::negotiate_local(r, w, 8192).expect("local extended negotiation");
    let (root, _) = mnt.attach(b"glenda", b"").expect("attach");
    let probe: CompoundProbeRead = mnt
        .compound_probe_read(
            root,
            &[b"mouse".to_vec()],
            0,
            OpenFormat::BINARY_V1,
            0,
            2,
            250,
        )
        .expect("compound probe read");
    assert_eq!(probe.qid.path, 3);
    assert_eq!(probe.data, b"ok");
    assert_eq!(probe.volatility.unwrap().class, 0x80);
    assert!(probe.request_bytes > 0);
    assert!(probe.reply_bytes > 0);
    let state = state.borrow();
    assert!(state.compound_obinary, "outer Tcompound carried EXT_OBINARY");
    assert!(state.compound_soft_mount, "outer Tcompound carried SOFT_MOUNT");
    assert_eq!(state.compound_deadline_ns, Some(250_000_000));
}
