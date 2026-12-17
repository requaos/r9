//! Copy to tools/mig-verify/examples/wire_bulk_peers.rs in the WC-5/6 review tree.

use crypto::key::Key;
use crypto::lane::{Direction, MeshLane};
use crypto::session::Transcript;
use ds::bulk::{LZ4, MAX_CHUNKS, PAGE, ZERO, lz4::Scratch};
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts};
use port::chan::transport::{Handshake, Role, Session, TransportConfig};
use port::chan::wire;
use r9term_proto::mux::SealedAeadMux;

const MSIZE: u32 = 65536;
const HANDLE: [u8; 8] = 19u64.to_le_bytes();

fn peers(role: Role, compress: bool) -> (Session, SealedAeadMux) {
    let mut hs = Handshake::new(role, TransportConfig { msize: MSIZE, ..Default::default() });
    let mut transcript = Transcript::new();
    for typ in [wire::TAUTH, wire::RAUTH] {
        let message = [7, 0, 0, 0, typ, 0, 0];
        hs.absorb_plain(&message);
        transcript.absorb(&message);
    }
    let (tx, rx) = match role {
        Role::Client => (Direction::ClientToServer, Direction::ServerToClient),
        Role::Server => (Direction::ServerToClient, Direction::ClientToServer),
    };
    let fixture = [if compress { 37 } else { 39 }; 32];
    let mux = SealedAeadMux::bootstrap(&fixture, &transcript.hash(), tx, rx, MSIZE, false);
    let mut session = hs.finish(Key::from_bytes(fixture));
    if compress {
        session.enable_lz4_bulk_for_non_sensitive_single_principal().unwrap();
    } else {
        session.enable_sparse_bulk();
    }
    (session, mux)
}

fn main() {
    let lane = MeshLane::BulkPage;
    let mut scratch = Scratch::new().unwrap();
    for compress in [false, true] {
        let (mut client, mut mux_client) = peers(Role::Client, compress);
        let (mut server, mut mux_server) = peers(Role::Server, compress);
        let mut cases = 0;
        let mut counts = [0; 4];
        let mut logical = 0;
        let mut actual = 0;
        let mut expanded = vec![];
        for pages in 1..=MAX_CHUNKS {
            for mask in 0..1usize << pages {
                let mut data = vec![0; pages * PAGE];
                for (i, page) in data.chunks_exact_mut(PAGE).enumerate() {
                    if mask & (1 << i) == 0 {
                        if i % 2 == 1 {
                            page.fill(0x41);
                        } else {
                            let mut seed = 12u64;
                            for b in page {
                                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                                *b = (seed >> 56) as u8;
                            }
                        }
                    }
                }
                if pages < MAX_CHUNKS && mask % 2 == 0 {
                    data.extend([9, 0, 0]);
                }
                for request in [true, false] {
                    let (tx, rx, mux_tx, mux_rx) = if request {
                        (&mut client, &mut server, &mut mux_client, &mut mux_server)
                    } else {
                        (&mut server, &mut client, &mut mux_server, &mut mux_client)
                    };
                    let msg = if request {
                        Msg::Tstream {
                            fid_handle: HANDLE,
                            stream_id: 5,
                            offset: 19,
                            count: data.len() as u32,
                            flags: msg::STREAM_DATA,
                            data: data.clone(),
                        }
                    } else {
                        Msg::Rstream { stream_id: 5, chunk_seq: 19, data: data.clone() }
                    };
                    let typ = msg::opcode(&msg);
                    let mut body = vec![];
                    msg::encode_body(&msg, &mut body).unwrap();
                    let exts = Exts {
                        stream_prio: (!request).then_some(0x8000_8000),
                        ..Default::default()
                    };
                    let mut tlvs = vec![];
                    tlv::encode(&exts, &mut tlvs);
                    let mut k = tx.seal_lane(lane, typ, 23, HANDLE, &exts, &body, 0).unwrap();
                    let mut u = vec![0; MSIZE as usize];
                    let n = mux_tx
                        .seal_bulk(
                            compress.then_some(&mut scratch),
                            typ,
                            23,
                            HANDLE,
                            exts.mask(),
                            &tlvs,
                            &body,
                            &mut u,
                        )
                        .unwrap();
                    u.truncate(n);
                    assert!(
                        u == k,
                        "wire mismatch: compress={compress} pages={pages} mask={mask} type={typ}, mux={n}, kernel={}",
                        k.len()
                    );
                    let user = mux_rx.open_bulk(&mut k, &mut expanded, compress).unwrap();
                    let kernel = rx.receive_lane(&mut u, 0, lane).unwrap();
                    assert!(user.body == body && kernel.body() == body);
                    assert_eq!(msg::decode_body(typ, kernel.body()).unwrap(), msg);
                    let bits = user.extensions.bulk.map_or(0, |layout| layout.flags());
                    assert_eq!(bits & ZERO != 0, mask != 0);
                    if !compress {
                        assert_eq!(bits & LZ4, 0);
                    }
                    counts[bits as usize] += 1;
                    cases += 1;
                    logical += 76 + tlvs.len() + body.len();
                    actual += n;
                }
            }
        }
        assert_eq!(cases, 1020);
        if compress {
            assert!(counts.iter().all(|n| *n > 0));
        }
        println!(
            "lz4={compress} cases={cases} raw/zero/lz4/both={counts:?} exact_bytes={logical} wire_bytes={actual}"
        );
    }
}
