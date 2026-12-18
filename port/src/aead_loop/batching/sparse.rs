use super::*;

const MS: u32 = 65536;
const NO_REKEY: u64 = 1 << 48;
const BULK: MeshLane = MeshLane::BulkPage;

fn lz4(session: &mut Session) {
    session.enable_lz4_bulk_for_non_sensitive_single_principal().unwrap();
}

fn endpoint(role: Role, enabled: bool) -> Session {
    let mut hs = Handshake::new(role, TransportConfig { msize: MS, ..Default::default() });
    hs.absorb_plain(&tauth_frame().unwrap());
    hs.absorb_plain(&plain_frame(wire::RAUTH, 1, &[0; 13]));
    let mut session = hs.finish(test_secret());
    if enabled {
        session.enable_sparse_bulk();
    }
    session
}

fn write_body(data: Vec<u8>) -> Vec<u8> {
    encoded_body(&Msg::Tstream {
        fid_handle: [3; 8],
        stream_id: 7,
        flags: msg::STREAM_DATA,
        offset: 19,
        count: data.len() as u32,
        data,
    })
    .unwrap()
}

fn mixed() -> Vec<u8> {
    let mut data = vec![0; 3 * PAGE_LEN + 7];
    data[PAGE_LEN..2 * PAGE_LEN].fill(0x5a);
    let mut seed = 0x1234_5678u32;
    for b in &mut data[2 * PAGE_LEN..3 * PAGE_LEN] {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        *b = seed as u8;
    }
    data[3 * PAGE_LEN] = 1;
    data
}

#[test]
fn sparse_lz4_mounted_credits_match_raw_through_rekey() {
    let data = mixed();
    let n = data.len() as u32;
    for codec in ["raw", "sparse", "lz4"] {
        let (file, peer) = mount_with_codec(MS, 8, false, |s| match codec {
            "sparse" => s.enable_sparse_bulk(),
            "lz4" => lz4(s),
            _ => (),
        });
        let mnt = file.mnt.as_ref().unwrap();
        let fid = **file.mnt_fid.as_ref().unwrap();
        for flags in [msg::STREAM_OPEN_WRITE, msg::STREAM_OPEN_READ] {
            assert_eq!(mnt.stream_open(fid, 1, flags).unwrap(), MS);
            for i in 0..12 {
                let off = i * n as u64;
                if flags == msg::STREAM_OPEN_WRITE {
                    assert_eq!(mnt.stream_write(fid, 1, off, &data).unwrap(), n);
                } else {
                    assert_eq!(mnt.stream_read(fid, 1, off, n).unwrap(), data);
                }
                assert_eq!(mnt.stream_committed(fid, 1), off + n as u64);
            }
            mnt.stream_fin(fid, 1).unwrap();
            let mut p = peer.lock().unwrap();
            assert!(p.session.session_mut().generation() >= 1);
            assert_eq!(p.windows, [vec![MS], [MS - n, MS - 2 * n, MS].repeat(4), vec![0]].concat());
            let wire = p.requests.iter().chain(&p.replies).sum::<usize>();
            let stored = match codec {
                "sparse" => 24 + 4096 + 4096 + 7,
                "lz4" => {
                    let (layout, _) =
                        ds::bulk::lz4::Scratch::new().unwrap().pack(&data).unwrap().unwrap();
                    assert_eq!(layout.flags(), ds::bulk::ZERO | ds::bulk::LZ4);
                    24 + layout.stored_len()
                }
                _ => data.len(),
            };
            assert_eq!(wire, 14 * 204 + 12 * stored);
            std::println!("wc56 {codec} flags={flags} bytes={} pairs=14 wire={wire}", n * 12);
            p.requests.clear();
            p.replies.clear();
            p.windows.clear();
        }
    }
}

#[test]
fn sparse_lz4_counters_refusal_and_fallback() {
    let mut sender = endpoint(Role::Client, false);
    let mut receiver = endpoint(Role::Server, false);
    lz4(&mut sender);
    lz4(&mut receiver);
    let data = mixed();
    let body = write_body(data.clone());
    let exts = tlv::Exts::default();
    let mut packet = sender.seal_lane(BULK, wire::TSTREAM, 1, [3; 8], &exts, &body, NOW).unwrap();
    let layout = tlv::parse(0x40, &packet[28..52]).unwrap().bulk_layout.unwrap();
    let lengths = layout.lengths();
    assert_eq!(lengths, &[0, lengths[1], 4096, 7]);
    assert!((1..4096).contains(&lengths[1]));
    let (_, stored) = ds::bulk::lz4::Scratch::new().unwrap().pack(&data).unwrap().unwrap();
    let keys = &receiver.recv_keys_snapshot()[BULK as usize];
    let start = 52 + 16 + 28;
    let mut offset = 0;
    for (&len, counter) in lengths[1..].iter().zip([65, 129, 193]) {
        let end = offset + len as usize;
        let mut block = packet[start + offset..start + end].to_vec();
        keys.keystream(0, counter, &mut block).unwrap();
        assert_eq!(block, stored[offset..end]);
        offset = end;
    }
    let mut sparse_only = endpoint(Role::Server, true);
    assert!(sparse_only.receive_lane(&mut packet.clone(), NOW, BULK).is_err());
    let mut broken = packet.clone();
    let block = &mut broken[start..start + lengths[1] as usize];
    block.fill(0);
    keys.keystream(0, 65, block).unwrap();
    let end = broken.len() - 32;
    let mac = keys.payload_mac(&broken[..end]);
    broken[end..].copy_from_slice(&mac);
    let bad = wire::Unverified::new(&mut broken, MS).unwrap();
    assert!(receiver.open_lane_lossy(BULK, bad, NOW, true).is_err());
    assert_eq!(receiver.receive_lane(&mut packet, NOW, BULK).unwrap().body(), body);
    let raw = write_body(data[8192..12288].to_vec());
    let mut packet = sender.seal_lane(BULK, wire::TSTREAM, 2, [3; 8], &exts, &raw, NOW).unwrap();
    assert_eq!(packet.len(), 104 + 4096);
    assert_eq!(receiver.receive_lane(&mut packet, NOW, BULK).unwrap().body(), raw);
}

#[test]
fn sparse_lz4_excludes_other_traffic_and_multiplexed_principals() {
    let mut sender = endpoint(Role::Client, false);
    let mut receiver = endpoint(Role::Server, false);
    lz4(&mut sender);
    lz4(&mut receiver);
    let body = write_body(vec![7; PAGE_LEN]);
    for (lane, typ) in [
        (MeshLane::Control, wire::TSTREAM),
        (BULK, wire::TWRITE),
        (MeshLane::Metadata, wire::TSTREAM),
    ] {
        let p = sender.seal_lane(lane, typ, 1, [3; 8], &tlv::Exts::default(), &body, NOW).unwrap();
        assert_eq!(wire::Header::decode(p[..28].try_into().unwrap()).ext_mask, 0);
    }
    let pooled = tlv::Exts { cap_token: Some(&[7; 32]), ..Default::default() };
    let response =
        encoded_body(&Msg::Rstream { stream_id: 7, chunk_seq: 0, data: vec![7; PAGE_LEN] })
            .unwrap();
    let page = encoded_body(&Msg::Rread { data: vec![0; PAGE_LEN] }).unwrap();
    let p = receiver
        .seal_lane(BULK, wire::RREAD, 1, [3; 8], &tlv::Exts::default(), &page, NOW)
        .unwrap();
    assert_eq!(p.len(), 80 + PAGE_LEN);
    let mut client = endpoint(Role::Client, false);
    lz4(&mut client);
    let mut packet = client.seal_lane(BULK, wire::TSTREAM, 2, [3; 8], &pooled, &body, NOW).unwrap();
    assert_eq!(packet.len(), 104 + 40 + PAGE_LEN);
    receiver.receive_lane(&mut packet, NOW, BULK).unwrap();
    let p = receiver
        .seal_lane(BULK, wire::RSTREAM, 2, [0; 8], &tlv::Exts::default(), &response, NOW)
        .unwrap();
    assert_eq!(p.len(), 92 + PAGE_LEN);
}

#[test]
fn sparse_ciphertext_uses_logical_counters_in_both_directions() {
    let mut data = vec![0; 7 * PAGE_LEN + 3];
    data[PAGE_LEN..2 * PAGE_LEN].fill(71);
    data[5 * PAGE_LEN..6 * PAGE_LEN].fill(92);
    data[7 * PAGE_LEN] = 9;
    for (tx, rx, typ, prefix) in [
        (Role::Client, Role::Server, wire::TSTREAM, 28),
        (Role::Server, Role::Client, wire::RSTREAM, 16),
    ] {
        let mut sender = endpoint(tx, true);
        let mut receiver = endpoint(rx, true);
        let mut body = if typ == wire::TSTREAM {
            write_body(data.clone())
        } else {
            encoded_body(&Msg::Rstream { stream_id: 7, chunk_seq: 19, data: data.clone() }).unwrap()
        };
        let exts = tlv::Exts {
            stream_prio: (typ == wire::RSTREAM).then_some(0x8000_4000),
            ..Default::default()
        };
        let mut request = body[..prefix].to_vec();
        if typ == wire::RSTREAM {
            request[12..16].fill(0);
        }
        let mut raw = sender.seal_lane(BULK, typ, 1, [3; 8], &exts, &request, NOW).unwrap();
        assert_eq!(raw[7], wire::FrameFlags::HAS_PAYLOAD);
        assert_eq!(raw.len(), 76 + exts.encoded_len() + prefix);
        assert_eq!(receiver.receive_lane(&mut raw, NOW, BULK).unwrap().body(), request);
        let mut packet = sender.seal_lane(BULK, typ, 2, [3; 8], &exts, &body, NOW).unwrap();
        let h = wire::Header::decode(packet[..28].try_into().unwrap());
        assert_eq!(h.seq, 1);
        assert_eq!(h.ext_mask, exts.mask() | 0x40);
        assert_eq!(h.ext_len as usize, exts.encoded_len() + 32);
        let start = 44 + h.ext_len as usize;
        assert_eq!(packet.len(), start + prefix + 8195 + 32);
        let keys = &receiver.recv_keys_snapshot()[BULK as usize];
        keys.keystream(1, 0, &mut body[..prefix]).unwrap();
        assert_eq!(&packet[start..start + prefix], &body[..prefix]);
        let mut pos = start + prefix;
        for (i, counter) in [(1, 65), (5, 321), (7, 449)] {
            let mut chunk = data.chunks(PAGE_LEN).nth(i).unwrap().to_vec();
            keys.keystream(1, counter, &mut chunk).unwrap();
            assert_eq!(packet[pos..pos + chunk.len()], chunk);
            pos += chunk.len();
        }
        keys.keystream(1, 0, &mut body[..prefix]).unwrap();
        let opened = receiver.receive_lane(&mut packet, NOW, BULK).unwrap();
        assert_eq!(opened.body(), body);
        assert!(receiver.receive_lane(&mut packet, NOW, BULK).is_err());
    }
}

#[test]
fn sparse_rejects_inconsistent_authenticated_frames_and_preserves_lossy_replay_state() {
    let mut sender = endpoint(Role::Client, true);
    let body = write_body(vec![0; 4096]);
    let packet = sender
        .seal_lane(BULK, wire::TSTREAM, 1, [3; 8], &tlv::Exts::default(), &body, NOW)
        .unwrap();
    assert_eq!(packet.len(), 120);
    assert_eq!(packet[7], wire::FrameFlags::HAS_PAYLOAD | wire::FrameFlags::PAGE_ALIGNED);
    assert_eq!(&packet[28..44], &[6, 0, 10, 0, 1, 1, 1, 0, 0, 16, 0, 0, 0, 0, 0, 0]);
    let mut default = endpoint(Role::Server, false);
    assert!(default.receive_lane(&mut packet.clone(), NOW, BULK).is_err());
    assert!(default.is_closed());
    let mut small =
        Handshake::new(Role::Server, TransportConfig { msize: 4096, ..Default::default() });
    small.absorb_plain(&tauth_frame().unwrap());
    small.absorb_plain(&plain_frame(wire::RAUTH, 1, &[0; 13]));
    let mut small = small.finish(test_secret());
    small.enable_sparse_bulk();
    assert!(small.verify_header_stage(BULK, &packet[..60]).is_err());
    let mut receiver = endpoint(Role::Server, true);
    let keys = &receiver.recv_keys_snapshot()[BULK as usize];
    let mut reject = |mut p: Vec<u8>, inline| {
        let mac = keys.header_mac(&p[..44]);
        p[44..60].copy_from_slice(&mac);
        let end = p.len() - 32;
        let mac = keys.payload_mac(&p[..end]);
        p[end..].copy_from_slice(&mac);
        let unverified = wire::Unverified::new(&mut p, MS).unwrap();
        assert!(receiver.open_lane_lossy(BULK, unverified, NOW, inline).is_err());
    };
    reject(packet.clone(), false);
    for (index, delta) in [
        (7, 1),
        (4, wire::TSTREAM ^ wire::RREAD),
        (33, 1),
        (43, 1),
        (60 + 20, 1),
        (60 + 24, 4 ^ 8),
        (60 + 26, 1),
    ] {
        let mut p = packet.clone();
        p[index] ^= delta;
        reject(p, true);
    }
    let mut overflow = packet.clone();
    for (byte, old) in overflow[72..80].iter_mut().zip(19u64.to_le_bytes()) {
        *byte ^= old ^ 0xff;
    }
    reject(overflow, true);
    let mut extra = packet.clone();
    extra.insert(88, 0);
    extra[0] += 1;
    reject(extra.clone(), true);
    extra[33] = ds::bulk::LZ4;
    extra[40] = 1;
    reject(extra, true);
    let mut bad_mac = packet.clone();
    bad_mac[119] ^= 1;
    let unverified = wire::Unverified::new(&mut bad_mac, MS).unwrap();
    assert!(receiver.open_lane_lossy(BULK, unverified, NOW, true).is_err());
    assert_eq!(receiver.receive_lane(&mut packet.clone(), NOW, BULK).unwrap().body(), body);
}

pub(super) enum Fault {
    BadMac,
    BecameVolatile,
    DataAck,
}

impl Fault {
    pub(super) fn deliver(self, peer: &mut Peer, buf: &[u8]) -> Result<u64> {
        assert_eq!(buf[4], wire::TSTREAM);
        let mut request = buf.to_vec();
        let header = wire::Header::decode(buf[..28].try_into().unwrap());
        assert_eq!(header.ext_mask, chan::EXT_BULK_LAYOUT);
        match self {
            Self::BadMac => *request.last_mut().unwrap() ^= 1,
            Self::BecameVolatile => peer.file.volatile = true,
            Self::DataAck => {
                let body = encoded_body(&Msg::Rstream {
                    stream_id: 1,
                    chunk_seq: 4096,
                    data: vec![0; 4096],
                })?;
                let reply = peer
                    .session
                    .session_mut()
                    .seal_lane(
                        MeshLane::BulkPage,
                        wire::RSTREAM,
                        header.tag,
                        [0; 8],
                        &tlv::Exts::default(),
                        &body,
                        NOW,
                    )
                    .unwrap();
                assert_eq!(reply.len(), 92 + 16);
                peer.rx.extend(reply);
                return Ok(buf.len() as u64);
            }
        }
        assert!(
            peer.session.handle_packet(&mut request, &mut peer.file, NOW, &mut Exchange).is_err()
        );
        Err("rejected sparse request")
    }
}

#[test]
fn sparse_refusal_before_vfs_or_client_progress() {
    for fault in [Fault::BadMac, Fault::BecameVolatile, Fault::DataAck] {
        let (file, peer) = mount_with_codec(MS, NO_REKEY, false, Session::enable_sparse_bulk);
        let mnt = file.mnt.as_ref().unwrap();
        let fid = **file.mnt_fid.as_ref().unwrap();
        mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE).unwrap();
        peer.lock().unwrap().fault = Some(fault);
        assert!(mnt.stream_write(fid, 1, 0, &[0; 4096]).is_err());
        assert_eq!(mnt.stream_committed(fid, 1), 0);
        let peer = peer.lock().unwrap();
        assert!(peer.fault.is_none());
        assert!(peer.file.calls.is_empty());
    }
}

#[test]
fn sparse_zero_write_overwrites_existing_data_and_resumes_a_short_commit() {
    let (file, peer) = mount_with_codec(MS, NO_REKEY, false, Session::enable_sparse_bulk);
    let mnt = file.mnt.as_ref().unwrap();
    let fid = **file.mnt_fid.as_ref().unwrap();
    mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE).unwrap();
    assert_eq!(mnt.stream_write(fid, 1, 0, &vec![9; 12290]).unwrap(), 12290);
    mnt.stream_fin(fid, 1).unwrap();
    mnt.stream_open_at(fid, 2, msg::STREAM_OPEN_WRITE | msg::STREAM_OPEN_READ, 1).unwrap();
    peer.lock().unwrap().file.write_limit = 4097;
    let zeros = vec![0; 12288];
    assert_eq!(mnt.stream_write(fid, 2, 1, &zeros).unwrap(), 4097);
    assert_eq!(mnt.stream_committed(fid, 2), 4098);
    assert_eq!(mnt.stream_read(fid, 2, 4097, 2).unwrap(), [0, 9]);
    peer.lock().unwrap().file.write_limit = usize::MAX;
    assert_eq!(mnt.stream_write(fid, 2, 1, &zeros).unwrap(), 8191);
    assert_eq!(mnt.stream_committed(fid, 2), 12289);
    assert_eq!(mnt.stream_read(fid, 2, 1, 12288).unwrap(), zeros);
    assert_eq!(mnt.stream_read(fid, 2, 12289, 2).unwrap(), [9]);
    let p = peer.lock().unwrap();
    assert_eq!(&p.requests[4..], &[104 + 24, 104, 104 + 16 + 4095, 104, 104]);
    assert_eq!(&p.replies[4..], &[100, 102, 100, 100 + 24, 101]);
    assert_eq!(&p.file.calls[1..], &[(1, 12288), (4097, 2), (4098, 8191), (1, 12288), (12289, 2)]);
}

#[test]
fn sparse_volatile_is_exact_raw_both_ways() {
    let (file, peer) = mount_with_codec(MS, NO_REKEY, true, lz4);
    let mnt = file.mnt.as_ref().unwrap();
    let fid = **file.mnt_fid.as_ref().unwrap();
    mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE | msg::STREAM_OPEN_READ).unwrap();
    assert_eq!(mnt.stream_write(fid, 1, 0, &[0; 4096]).unwrap(), 4096);
    assert_eq!(mnt.stream_read(fid, 1, 0, 4096).unwrap(), [0; 4096]);
    let p = peer.lock().unwrap();
    assert_eq!(p.requests, [120, 4216, 120]);
    assert_eq!(p.replies, [116, 116, 4212]);
}

#[test]
fn sparse_measured_stream_round_trips() {
    for (msize, kind, len) in [
        (8192, "zero", 1 << 20),
        (MS, "zero", 1 << 20),
        (MS, "dense", 1 << 20),
        (MS, "mixed", (1 << 20) - 1),
    ] {
        let mut bytes = vec![0; len];
        for (i, page) in bytes.chunks_mut(PAGE_LEN).enumerate() {
            if kind == "dense" || (kind == "mixed" && i % 2 == 1 && page.len() == PAGE_LEN) {
                for (j, b) in page.iter_mut().enumerate() {
                    *b = ((i + j) % 251) as u8;
                }
            }
        }
        for enabled in [false, true] {
            let (file, peer) = mount_with_codec(msize, NO_REKEY, false, |s| {
                if enabled {
                    s.enable_sparse_bulk();
                }
            });
            let mnt = file.mnt.as_ref().unwrap();
            let fid = **file.mnt_fid.as_ref().unwrap();
            for flags in [msg::STREAM_OPEN_WRITE, msg::STREAM_OPEN_READ] {
                mnt.stream_open(fid, 1, flags).unwrap();
                let write = flags == msg::STREAM_OPEN_WRITE;
                if write {
                    assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap() as usize, len);
                } else {
                    let mut got = Vec::new();
                    while got.len() != len {
                        let data = mnt
                            .stream_read(fid, 1, got.len() as u64, (len - got.len()) as u32)
                            .unwrap();
                        assert!(!data.is_empty());
                        got.extend(data);
                    }
                    assert_eq!(got, bytes);
                }
                assert_eq!(mnt.stream_committed(fid, 1), len as u64);
                mnt.stream_fin(fid, 1).unwrap();
                let mut p = peer.lock().unwrap();
                let cap = (msize as usize - if write { 104 } else { 100 }).min(32768);
                let pairs = len.div_ceil(cap) + 2;
                assert_eq!((p.requests.len(), p.replies.len()), (pairs, pairs));
                let wire = p.requests.iter().chain(&p.replies).sum::<usize>();
                let saved = match (enabled, msize, kind) {
                    (true, MS, "zero") => 32 * (32768 - 32),
                    (true, MS, "mixed") => 32 * (16384 - 32),
                    (true, 8192, "zero") => {
                        (len / cap + usize::from(len % cap >= 4096)) * (4096 - 16)
                    }
                    _ => 0,
                };
                assert_eq!(wire, len + 204 * pairs - saved);
                std::println!(
                    "wc5 {msize} {kind} enabled={enabled} write={write} pairs={pairs} wire={wire}"
                );
                p.requests.clear();
                p.replies.clear();
            }
        }
    }
}
