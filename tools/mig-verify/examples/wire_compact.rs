//! Compare the host kernel codec with r9term. `--check` enforces the new contract.

use crypto::key::Key;
use crypto::lane::{Direction, MeshLane};
use crypto::session::Transcript;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use port::chan::transport::{Handshake, Role, Session, TransportConfig};
use port::chan::wire;
use r9term_proto::mux::SealedAeadMux;

const MSIZE: u32 = 65_536;
const HANDLE: [u8; 8] = 19u64.to_le_bytes();

fn peers(role: Role, generation: u64) -> (Session, SealedAeadMux) {
    let mut hs = Handshake::new(role, TransportConfig { msize: MSIZE, ..Default::default() });
    let mut transcript = Transcript::new();
    for typ in [wire::TAUTH, wire::RAUTH] {
        let fixture = [7, 0, 0, 0, typ, 0, 0];
        hs.absorb_plain(&fixture);
        transcript.absorb(&fixture);
    }
    let (tx, rx) = match role {
        Role::Client => (Direction::ClientToServer, Direction::ServerToClient),
        Role::Server => (Direction::ServerToClient, Direction::ClientToServer),
    };
    let mut secret = [0x42; 32];
    secret[..8].copy_from_slice(&generation.to_le_bytes());
    let mux = SealedAeadMux::bootstrap(&secret, &transcript.hash(), tx, rx, MSIZE, false);
    (hs.finish(Key::from_bytes(secret)), mux)
}

fn main() {
    let strict = std::env::args().skip(1).any(|a| a == "--check");
    let (mut kernel_client, mut mux_client) = peers(Role::Client, 0);
    let (mut kernel_server, mut mux_server) = peers(Role::Server, 0);
    let mut cases = 0;
    let mut padded = 0;
    let mut mismatch = 0;
    let mut total = 0;
    let mut saved = 0;
    println!("opcode data_bytes encoded_frame exact_frame peer_parity");
    for n in
        [0, 1, 63, 64, 65, 100, 512, 1024, 1500, 4000, 4095, 4096, 4097, 6000, 8112, 8192, 16384]
    {
        let mut data: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
        if let Some(last) = data.last_mut() {
            *last = 0;
        }
        for (prefix, msg) in [
            (4, Msg::Rread { data: data.clone() }),
            (16, Msg::Twrite { fid: 19, offset: 123, data: data.clone() }),
            (
                28,
                Msg::Tstream {
                    fid_handle: HANDLE,
                    stream_id: 5,
                    offset: 4096,
                    count: if n == 0 { 4096 } else { n as u32 },
                    flags: msg::STREAM_DATA,
                    data: data.clone(),
                },
            ),
            (16, Msg::Rstream { stream_id: 5, chunk_seq: 4096, data: data.clone() }),
        ] {
            let typ = msg::opcode(&msg);
            let lane = match typ {
                wire::TSTREAM | wire::RSTREAM => MeshLane::BulkPage,
                _ => MeshLane::Control,
            };
            let (tx, rx, other_tx, other_rx) = if matches!(typ, wire::TWRITE | wire::TSTREAM) {
                (&mut kernel_client, &mut kernel_server, &mut mux_client, &mut mux_server)
            } else {
                (&mut kernel_server, &mut kernel_client, &mut mux_server, &mut mux_client)
            };
            let mut body = Vec::new();
            msg::encode_body(&msg, &mut body).unwrap();
            let current = wire::packet_len(0, body.len(), MSIZE).unwrap() as usize;
            let exact = 76 + prefix + n;
            assert_eq!(&body[prefix..prefix + n], data);
            assert!(body[prefix + n..].iter().all(|&b| b == 0));
            padded += usize::from(current != exact);
            total += current;
            saved += current - exact;

            // Probe exact data even on the old encoder; strict mode separately rejects any padding.
            body.truncate(prefix + n);
            assert_eq!(msg::decode_body(typ, &body).unwrap(), msg);
            let mut kernel =
                tx.seal_lane(lane, typ, 23, HANDLE, &Exts::default(), &body, 0).unwrap();
            let mut mux = vec![0; exact];
            let size = other_tx.seal(lane, typ, 23, HANDLE, 0, &[], &body, &mut mux).unwrap();
            assert_eq!((kernel.len(), size), (exact, exact));
            let same = kernel == mux && wire::FrameFlags::is_page_aligned(kernel[7]) == (n != 0);
            let mux_read = other_rx.open(lane, &mut kernel).is_ok_and(|v| v.body == body);
            let kernel_read = rx.receive_lane(&mut mux, 0, lane).is_ok_and(|v| v.body() == body);
            let parity = same && mux_read && kernel_read;
            mismatch += usize::from(!parity);
            cases += 1;
            println!("{typ} {n} {current} {exact} {parity}");
            // Rejection closes the connection. Don't attribute that closure to later cases.
            if !mux_read || !kernel_read {
                (kernel_client, mux_client) = peers(Role::Client, cases);
                (kernel_server, mux_server) = peers(Role::Server, cases);
            }
        }
    }
    println!(
        "cases={cases} padded={padded} peer_mismatches={mismatch} encoded_bytes={total} padding_bytes={saved}"
    );
    if strict && (padded != 0 || mismatch != 0) {
        std::process::exit(1);
    }
}
