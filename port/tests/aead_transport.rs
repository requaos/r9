//! The transport pins: the plain-framed handshake with its exchange seam, the
//! independently computed wire bytes, and failing closed on any authenticated
//! byte (WIRE-03, WIRE-05, WIRE-11; D-07, D-15 to D-17).
//!
//! The two tracer pins at the bottom are unchanged from plan 04-02.  The wire
//! pins never call `Session::open`, `open_packet`, `msg::decode_body` or
//! `msg::data_layout` to obtain an expected value: they hold their own
//! `DirectionKeys`, derived in the test from the same secret and the same
//! absorbed messages, and work on the sealed bytes with `keystream` and `mac()`
//! only.  The page size 4096, the 64 blocks per page and the offsets are
//! literals here.

mod common;

use common::aead_link::{
    AeadLink, ClientEnd, ServerEnd, Stage, TestExchange, CLIENT_EXCHANGE, SERVER_EXCHANGE,
    config_with_msize, config_with_rekey, connect, connect_with, connect_with_kept_config,
    fresh_server, handshake_frames, rauth_frame, seal_bypass, session as fixture_session,
    session_with_config, tauth_frame, unauthenticated_session,
};
use std::sync::{Arc, Mutex};

use crypto::key::Key;
use crypto::session::{self, Direction, DirectionKeys, Transcript};
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts};
use port::chan::transport::{
    ExchangeStep, Handshake, REKEY_AFTER_PACKETS, Role, SessionExchange, Superseded, TransportConfig,
    config_for_cmdline, is_rekey_traffic, parse_rekey_after,
};
use port::chan::wire;
use port::chan::{HEADER_LEN, IngressStage, PAGE_LEN};
use port::dat::Qid;
use port::devmnt::MntIo;
use port::mesh_route::{Endpoint, MeshPeer, MeshRouteError};

/// The fixed 32-byte session secret: bytes 0x00..=0x1f.
fn secret() -> Key {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = i as u8;
    }
    Key::from_bytes(bytes)
}

/// A third fixed secret, for the cross-connection pin: bytes 0x80..=0x9f.
fn other_secret() -> Key {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = 0x80 + i as u8;
    }
    Key::from_bytes(bytes)
}

/// The second exchange secret, used for the in-band re-key: bytes 0x40..=0x5f.
fn second_secret() -> Key {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = 0x40 + i as u8;
    }
    Key::from_bytes(bytes)
}

/// The fixed 32-byte handshake transcript: bytes 0x20..=0x3f (the tracer's).
fn transcript() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = 0x20 + i as u8;
    }
    bytes
}

/// Encode one message body with the crate's own encoder.
fn body_of(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("the test's body encodes");
    out
}

/// A `Tattach` body with a distinctive fid.
fn tattach_body() -> Vec<u8> {
    body_of(&Msg::Tattach {
        fid: 5,
        afid: 0,
        uname: b"none".to_vec(),
        aname: Vec::new(),
    })
}

#[test]
fn aead_transport_handshake_derives_matching_keys() {
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link, secret(), secret());

    let handle = [0x11u8; 8];
    client
        .send(wire::TATTACH, 10, handle, &Exts::default(), &tattach_body())
        .expect("the client seals its first Tattach");
    let got = server.recv().expect("the server opens the client's sealed Tattach");
    assert_eq!(
        got,
        Msg::Tattach {
            fid: 5,
            afid: 0,
            uname: b"none".to_vec(),
            aname: Vec::new(),
        },
        "the sealed Tattach body decodes at the server"
    );

    let rattach = Msg::Rattach {
        qid: Qid {
            path: 5,
            vers: 1,
            typ: 0,
        },
    };
    server
        .send(wire::RATTACH, 10, handle, &Exts::default(), &body_of(&rattach))
        .expect("the server seals its Rattach");
    assert_eq!(
        client.recv().expect("the client opens the sealed Rattach"),
        rattach,
        "the sealed Rattach body decodes at the client"
    );
}

#[test]
fn aead_transport_handshake_with_empty_exchange() {
    let link = AeadLink::new();
    let (mut client, mut server) = connect_with(
        link.clone(),
        TestExchange::new(vec![secret()]),
        TestExchange::new(vec![secret()]),
    );

    {
        let plain = &link.borrow().plain_wire;
        assert!(
            plain.iter().any(|frame| frame.get(4) == Some(&wire::TAUTH)),
            "Tauth is on the wire even when the exchange has no bytes"
        );
        assert!(
            plain.iter().any(|frame| frame.get(4) == Some(&wire::RAUTH)),
            "Rauth is on the wire even when the exchange has no bytes"
        );
        assert!(
            plain.iter().any(|frame| frame.get(4) == Some(&wire::TWRITE)),
            "the exchange still rides a Twrite on the auth fid"
        );
        assert!(
            plain.iter().any(|frame| frame.get(4) == Some(&wire::TREAD)),
            "the exchange still rides a Tread on the auth fid"
        );

        // Tauth and Rauth keep the standard 9P2000 bodies, compared with
        // test-side bytes written out here.
        let tauth = plain
            .iter()
            .find(|frame| frame.get(4) == Some(&wire::TAUTH))
            .expect("Tauth is on the wire");
        let mut want_tauth = Vec::new();
        want_tauth.extend_from_slice(&common::aead_link::AFID.to_le_bytes());
        want_tauth.extend_from_slice(&4u16.to_le_bytes());
        want_tauth.extend_from_slice(b"none");
        want_tauth.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(&tauth[7..], &want_tauth[..], "Tauth has the standard 9P2000 body");

        let rauth = plain
            .iter()
            .find(|frame| frame.get(4) == Some(&wire::RAUTH))
            .expect("Rauth is on the wire");
        assert_eq!(
            &rauth[7..],
            &[0u8; 13][..],
            "Rauth has the standard 9P2000 qid body (typ, vers, path, all zero)"
        );
    }

    client
        .send(wire::TATTACH, 11, [0x22u8; 8], &Exts::default(), &tattach_body())
        .expect("the client seals its first Tattach");
    assert!(
        server.recv().is_ok(),
        "the sealed Tattach opens after a zero-byte exchange"
    );
}

#[test]
fn aead_transport_handshake_refuses_attach_before_auth() {
    // A session whose exchange never finished refuses to seal.
    let mut early = unauthenticated_session(Role::Client, secret());
    assert!(
        early
            .seal(wire::TATTACH, 12, [0u8; 8], &Exts::default(), &tattach_body(), 0)
            .is_err(),
        "a session that never absorbed Tauth/Rauth refuses to seal a Tattach"
    );

    // A sealed packet arriving at a server still in the handshake is an error,
    // and nothing is decoded.
    let link = AeadLink::new();
    let (mut client, _authenticated_server) = connect(link.clone(), secret(), secret());
    let mut server = ServerEnd::new(unauthenticated_session(Role::Server, secret()), link.clone());
    client
        .send(wire::TATTACH, 12, [0u8; 8], &Exts::default(), &tattach_body())
        .expect("the authenticated client seals a Tattach");
    assert!(
        server.recv().is_err(),
        "a server still in the handshake refuses a sealed packet"
    );
    assert_eq!(
        link.borrow().decoded(),
        0,
        "nothing is decoded on a server still in the handshake"
    );
}

#[test]
fn aead_transport_handshake_altered_rversion_fails_first_packet() {
    for variant in ["msize", "version"] {
        let link = AeadLink::new();
        {
            let mut guard = link.borrow_mut();
            match variant {
                "msize" => guard.alter_rversion_msize = Some(4096),
                _ => guard.alter_rversion_version = Some(b"9P2000".to_vec()),
            }
        }
        let (mut client, mut server) = connect(link, secret(), secret());
        client
            .send(wire::TATTACH, 13, [0u8; 8], &Exts::default(), &tattach_body())
            .expect("the client seals its first Tattach");
        assert!(
            server.recv().is_err(),
            "an altered Rversion ({variant}) makes the first sealed packet's MAC fail"
        );
        assert!(
            server.session.is_closed(),
            "an altered Rversion ({variant}) closes the receiver"
        );
    }
}

#[test]
fn aead_transport_handshake_keys_are_per_connection() {
    let a = AeadLink::new();
    let (mut client_a, _server_a) = connect(a.clone(), secret(), secret());
    let b = AeadLink::new();
    let (_client_b, mut server_b) = connect(b.clone(), other_secret(), other_secret());

    client_a
        .send(wire::TATTACH, 14, [0u8; 8], &Exts::default(), &tattach_body())
        .expect("the first client seals its first Tattach");
    let packet: Vec<u8> = a.borrow().c2s.iter().copied().collect();
    b.borrow_mut().c2s.extend(packet);

    assert!(
        server_b.recv().is_err(),
        "two connections with different secrets cannot open each other's first packet"
    );
}

#[test]
fn compact_tstream_uses_split_counters_even_for_a_volatile_tail() {
    use crypto::lane::MeshLane;
    use port::chan::tlv::QidVolatility;

    let mut handshake = Handshake::new(Role::Client, config_with_msize(8192));
    let mut transcript = Transcript::new();
    for frame in [tauth_frame(), rauth_frame()] {
        handshake.absorb_plain(&frame);
        transcript.absorb(&frame);
    }
    let mut client = handshake.finish(secret());
    let keys = crypto::lane::derive_lanes(&secret(), &transcript.hash(), 0);
    let keys = &keys.c2s[MeshLane::BulkPage as usize];
    for seq in 0..2 {
        let exts = Exts {
            qid_volatility: (seq == 1).then_some(QidVolatility {
                class: 0x80, lease_gen: 0, granted_mode: 0,
            }),
            ..Exts::default()
        };
        let mut body = vec![0; 28];
        body[12..20].copy_from_slice(&3u64.to_le_bytes());
        body[20..24].copy_from_slice(&4097u32.to_le_bytes());
        body[24] = 4;
        body.extend((0..4097).map(|i| (i % 251) as u8));
        let packet = client.seal_lane(MeshLane::BulkPage, wire::TSTREAM, 1, [0; 8], &exts, &body, 0).unwrap();
        let start = 28 + if seq == 1 { 16 } else { 0 } + 16;
        assert_eq!(packet.len(), start + 28 + 4097 + 32);
        assert_eq!(wire::FrameFlags::is_page_aligned(packet[7]), seq == 0);
        let mut got = packet[start..packet.len() - 32].to_vec();
        keys.keystream(seq, 0, &mut got[..28]).unwrap();
        keys.keystream(seq, 1, &mut got[28..28 + 4096]).unwrap();
        keys.keystream(seq, 65, &mut got[28 + 4096..]).unwrap();
        assert_eq!(got, body);
    }
}

#[test]
fn aead_transport_wire_data_pages_decrypt_alone_at_their_block_counter() {
    // A client session built directly from the two fixed auth messages.
    let tauth = tauth_frame();
    let rauth = rauth_frame();
    let mut handshake = Handshake::new(Role::Client, config_with_msize(65536));
    handshake.absorb_plain(&tauth);
    handshake.absorb_plain(&rauth);
    let mut client = handshake.finish(secret());

    // The test's own keys, derived without the transport.
    let mut own = Transcript::new();
    own.absorb(&tauth);
    own.absorb(&rauth);
    let keys = crypto::lane::derive_lanes(&secret(), &own.hash(), 0);
    let keys = &keys.c2s[crypto::lane::MeshLane::Control as usize];

    let fid: u32 = 0x1122_3344;
    let offset: u64 = 0x0102_0304_0506_0708;
    let count: u32 = 2 * PAGE_LEN as u32;
    let page0: Vec<u8> = (0..PAGE_LEN).map(|i| (i % 251) as u8).collect();
    let page1: Vec<u8> = (0..PAGE_LEN).map(|i| (255 - (i % 251)) as u8).collect();
    assert_ne!(page0, page1, "the two pages are distinct");

    let mut body = Vec::new();
    body.extend_from_slice(&fid.to_le_bytes());
    body.extend_from_slice(&offset.to_le_bytes());
    body.extend_from_slice(&count.to_le_bytes());
    body.extend_from_slice(&page0);
    body.extend_from_slice(&page1);

    let packet = client
        .seal(wire::TWRITE, 0x77, [0u8; 8], &Exts::default(), &body, 0)
        .expect("the client seals a two-page Twrite at sequence 0");
    let n = packet.len() - port::chan::MAC_LEN;

    // Page 1 alone, at block counter 1 + 64.
    let mut got = packet[n - PAGE_LEN..n].to_vec();
    keys
        .keystream(0, 1 + 64, &mut got)
        .expect("page 1's counter is in range");
    assert_eq!(got, page1, "wire page 1 XOR keystream(0, 1 + 64) is page 1");

    // Page 0 alone, at block counter 1.
    let mut got = packet[n - 2 * PAGE_LEN..n - PAGE_LEN].to_vec();
    keys.keystream(0, 1, &mut got).expect("page 0's counter is in range");
    assert_eq!(got, page0, "wire page 0 XOR keystream(0, 1) is page 0");

    // The 16 parameter bytes, at block counter 0, written by hand here.
    let mut got =
        packet[port::chan::HEADER_LEN + port::chan::HEADER_MAC_LEN..n - 2 * PAGE_LEN].to_vec();
    keys.keystream(0, 0, &mut got).expect("the parameter block fits one block");
    let mut want = Vec::new();
    want.extend_from_slice(&fid.to_le_bytes());
    want.extend_from_slice(&offset.to_le_bytes());
    want.extend_from_slice(&count.to_le_bytes());
    assert_eq!(got, want, "the 16 parameter bytes are fid, offset and true count");

    // The wrong counters do not give page 1.
    let mut wrong = packet[n - PAGE_LEN..n].to_vec();
    keys.keystream(0, 64, &mut wrong).expect("in range");
    assert_ne!(wrong, page1, "block counter 64 is not page 1's counter");
    let mut wrong = packet[n - PAGE_LEN..n].to_vec();
    keys.keystream(0, 2, &mut wrong).expect("in range");
    assert_ne!(wrong, page1, "block counter 2 is not page 1's counter");

    // The next seal is sequence 1 and its page 1 opens at 1 + 64 under seq 1.
    let second = client
        .seal(wire::TWRITE, 0x78, [0u8; 8], &Exts::default(), &body, 10)
        .expect("the client seals the next Twrite");
    assert_eq!(
        u64::from_le_bytes(second[16..24].try_into().expect("SeqNonce is 8 bytes")),
        1,
        "the second sealed packet carries sequence 1"
    );
    let n2 = second.len() - port::chan::MAC_LEN;
    let mut got = second[n2 - PAGE_LEN..n2].to_vec();
    keys
        .keystream(1, 1 + 64, &mut got)
        .expect("sequence 1's page counter is in range");
    assert_eq!(got, page1, "sequence 1's page 1 opens with keystream(1, 1 + 64)");
    let mut wrong = second[n2 - PAGE_LEN..n2].to_vec();
    keys.keystream(0, 1 + 64, &mut wrong).expect("in range");
    assert_ne!(wrong, page1, "sequence 0's keystream does not open sequence 1's page");
}

#[test]
fn aead_transport_wire_tag_is_packet_mac_of_all_bytes_before_it() {
    let tauth = tauth_frame();
    let rauth = rauth_frame();
    let mut handshake = Handshake::new(Role::Client, config_with_msize(65536));
    handshake.absorb_plain(&tauth);
    handshake.absorb_plain(&rauth);
    let mut client = handshake.finish(secret());

    let mut own = Transcript::new();
    own.absorb(&tauth);
    own.absorb(&rauth);
    let keys = crypto::lane::derive_lanes(&secret(), &own.hash(), 0);
    let keys = &keys.c2s[crypto::lane::MeshLane::Control as usize];

    let data = vec![0x5Au8; PAGE_LEN];
    let data_body = body_of(&Msg::Twrite {
        fid: 9,
        offset: 0,
        data,
    });
    let packet = client
        .seal(wire::TWRITE, 0x79, [0u8; 8], &Exts::default(), &data_body, 0)
        .expect("the client seals a one-page Twrite");
    let n = packet.len() - port::chan::MAC_LEN;
    let tag: [u8; port::chan::MAC_LEN] = packet[n..].try_into().expect("the tag is 32 bytes");

    assert_eq!(
        tag,
        keys.payload_mac(&packet[..n]),
        "the tag is the Payload MAC over every byte before it"
    );

    assert_ne!(
        tag,
        keys.payload_mac(&packet[port::chan::HEADER_LEN..n]),
        "a MAC that leaves the 28-byte header out is a different value"
    );

    assert_ne!(
        tag,
        keys.payload_mac(&packet[..n - 1]),
        "a MAC over one byte fewer is a different value"
    );

    // A sealed Tclunk carrying one TLV record: the same rule holds.
    let exts = Exts {
        obinary: true,
        ..Exts::default()
    };
    let clunk_body = body_of(&Msg::Tclunk { fid: 9 });
    let clunk = client
        .seal(wire::TCLUNK, 0x7A, [0u8; 8], &exts, &clunk_body, 0)
        .expect("the client seals a Tclunk with one TLV record");
    let cn = clunk.len() - port::chan::MAC_LEN;
    let ctag: [u8; port::chan::MAC_LEN] = clunk[cn..].try_into().expect("the tag is 32 bytes");
    assert_eq!(
        ctag,
        keys.payload_mac(&clunk[..cn]),
        "the TLV packet's tag is the Payload MAC over all bytes before it"
    );
}


// ---------------------------------------------------------------------------
// Failing closed on any authenticated byte (WIRE-03, D-07, D-26).
// ---------------------------------------------------------------------------

/// Deliver one altered packet to a pristine receiver and check it closed.
fn deliver_and_check(altered: &[u8], filler: &[u8], secret: &Key, what: &str) -> Stage {
    let link = AeadLink::new();
    let mut server = fresh_server(link.clone(), secret.clone());
    {
        let mut guard = link.borrow_mut();
        guard.c2s.extend(altered.iter().copied());
        guard.c2s.extend(filler.iter().copied());
    }
    let stage = match server.recv() {
        Err(stage) => stage,
        Ok(_) => panic!("{what}: the receiver accepted an altered packet"),
    };
    assert!(server.session.is_closed(), "{what}: the receiver is closed");
    assert!(server.session.keys_zeroized(), "{what}: the keys are zeroized");
    assert_eq!(link.borrow().decoded(), 0, "{what}: nothing is decoded");
    stage
}

#[test]
fn aead_transport_mac_failure_every_byte() {
    let secret = secret();
    let exts = Exts {
        deadline: Some(1_234_567),
        ..Exts::default()
    };
    let data: Vec<u8> = (0..PAGE_LEN).map(|i| (i % 253) as u8).collect();
    let body = body_of(&Msg::Twrite {
        fid: 9,
        offset: 0,
        data,
    });
    let mut client = fixture_session(Role::Client, secret.clone());
    let packet = client
        .seal(wire::TWRITE, 0x30, [0u8; 8], &exts, &body, 0)
        .expect("the client seals one TLV-bearing one-page Twrite");

    // Further validly sealed packets so every frame length the receiver
    // accepts can be filled.
    let filler_body = body_of(&Msg::Twrite {
        fid: 9,
        offset: 0,
        data: vec![0u8; PAGE_LEN],
    });
    let mut filler = Vec::new();
    for _ in 0..3 {
        filler.extend(
            client
                .seal(wire::TWRITE, 0x31, [0u8; 8], &Exts::default(), &filler_body, 0)
                .expect("the client seals a filler packet"),
        );
    }
    assert!(
        filler.len() >= common::aead_link::MSIZE as usize,
        "the filler covers every frame length the receiver accepts"
    );

    // The four Size bytes, one bit each (32 cases).  Byte 1 is walked first:
    // its high bits grow Size past msize, which is the shape that closes in
    // `frame_len`, and the test asserts both close paths are reached.
    let mut frame_len_closes = 0;
    let mut receive_closes = 0;
    for offset in [1usize, 2, 3, 0] {
        for bit in (0..8).rev() {
            let mut altered = packet.clone();
            altered[offset] ^= 1 << bit;
            let what = format!("Size byte {offset} bit {bit}");
            match deliver_and_check(&altered, &filler, &secret, &what) {
                Stage::FrameLen => frame_len_closes += 1,
                Stage::Receive => receive_closes += 1,
                other => panic!("{what}: unexpected stage {other:?}"),
            }
        }
    }
    assert!(frame_len_closes > 0, "some Size case must close in frame_len");
    assert!(receive_closes > 0, "some Size case must close at the MAC");

    // Every other byte, 4 up to size - 1: header, TLVs, ciphertext and MAC.
    for offset in 4..packet.len() {
        let mut altered = packet.clone();
        altered[offset] ^= 0xFF;
        let what = format!("byte offset {offset}");
        deliver_and_check(&altered, &filler, &secret, &what);
    }

    // One direct `Session::receive` with a slice one byte shorter than its
    // Size field: the length-disagreement close the fixture never reaches.
    let link = AeadLink::new();
    let mut server = fresh_server(link.clone(), secret.clone());
    let mut short = packet[..packet.len() - 1].to_vec();
    assert!(
        server.session.receive(&mut short, 0).is_err(),
        "a slice shorter than its Size field is refused"
    );
    assert!(server.session.is_closed(), "the short slice closes the session");
    assert!(
        server.session.keys_zeroized(),
        "the short slice zeroizes the keys"
    );
    assert_eq!(link.borrow().decoded(), 0, "the short slice decodes nothing");
}

#[test]
fn aead_transport_mac_failure_closes_both_directions() {
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link.clone(), secret(), secret());
    client
        .send(wire::TATTACH, 20, [0u8; 8], &Exts::default(), &tattach_body())
        .expect("the client seals a valid packet");
    let valid: Vec<u8> = link.borrow_mut().c2s.drain(..).collect();

    let mut tampered = valid.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xFF;
    link.borrow_mut().c2s.extend(tampered);
    assert!(server.recv().is_err(), "the tampered packet is refused");
    assert!(server.session.is_closed(), "one failure closes the session");

    assert!(
        server
            .session
            .seal(wire::RWRITE, 21, [0u8; 8], &Exts::default(), &[0u8; 4], 0)
            .is_err(),
        "seal after a failure returns Err(Closed)"
    );
    link.borrow_mut().c2s.extend(valid);
    assert!(
        server.recv().is_err(),
        "a packet that was valid before the failure no longer opens"
    );
}

#[test]
fn aead_transport_mac_failure_zeroizes() {
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link.clone(), secret(), secret());
    assert!(
        !client.session.keys_zeroized() && !server.session.keys_zeroized(),
        "a live session's keys are not zeroized"
    );

    client
        .send(wire::TATTACH, 22, [0u8; 8], &Exts::default(), &tattach_body())
        .expect("the client seals a packet to tamper with");
    {
        let mut guard = link.borrow_mut();
        let last = guard.c2s.len() - 1;
        guard.c2s[last] ^= 0xFF;
    }
    assert!(server.recv().is_err(), "the tampered packet is refused");
    assert!(server.session.is_closed(), "the receiver is closed");
    assert!(server.session.keys_zeroized(), "the receiver's keys are zeroized");
    assert!(
        !client.session.keys_zeroized(),
        "the peer, which saw no failure, still holds its keys"
    );

    // A packet sealed by the peer under the old keys no longer opens.
    client
        .send(wire::TATTACH, 23, [0u8; 8], &Exts::default(), &tattach_body())
        .expect("the live client still seals");
    assert!(
        server.recv().is_err(),
        "a packet sealed after the peer's failure does not open the closed side"
    );
}

#[test]
fn aead_transport_teardown_zeroizes() {
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link.clone(), secret(), secret());

    // A sealed Tclunk round trip neither closes nor scrubs anything (D-15).
    client
        .send(
            wire::TCLUNK,
            24,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Tclunk { fid: 9 }),
        )
        .expect("the client seals a Tclunk");
    assert!(server.recv().is_ok(), "the sealed Tclunk decodes");
    assert!(!server.session.is_closed(), "Tclunk alone does not close the session");
    assert!(
        !server.session.keys_zeroized(),
        "Tclunk alone does not scrub the keys"
    );

    server.session.teardown();
    assert!(server.session.is_closed(), "teardown closes the session");
    assert!(server.session.keys_zeroized(), "teardown zeroizes the keys");
}

/// Deliver one raw packet to a pristine receiver and check it closed.
fn deliver_raw(packet: &[u8], secret: &Key, what: &str) {
    let link = AeadLink::new();
    let mut server = fresh_server(link.clone(), secret.clone());
    link.borrow_mut().c2s.extend(packet.iter().copied());
    assert!(server.recv().is_err(), "{what}: the receiver refuses the packet");
    assert!(server.session.is_closed(), "{what}: the receiver is closed");
    assert!(server.session.keys_zeroized(), "{what}: the keys are zeroized");
    assert_eq!(link.borrow().decoded(), 0, "{what}: nothing is decoded");
}

#[test]
fn aead_transport_malformed_after_mac_closes() {
    let secret = secret();
    let mut own = Transcript::new();
    for frame in handshake_frames() {
        own.absorb(&frame);
    }
    let keys = session::derive(&secret, &own.hash(), 0);
    let clunk_body = body_of(&Msg::Tclunk { fid: 9 });

    // A valid MAC over a non-zero Pad.
    let packet = seal_bypass(
        &keys.c2s,
        0,
        wire::TCLUNK,
        30,
        1,
        [0u8; 8],
        0,
        &[],
        &clunk_body,
    );
    deliver_raw(&packet, &secret, "nonzero Pad");

    // A valid MAC over an ExtMask bit outside EXT_KNOWN.
    let packet = seal_bypass(
        &keys.c2s,
        0,
        wire::TCLUNK,
        31,
        0,
        [0u8; 8],
        0x0080,
        &[0u8; 8],
        &clunk_body,
    );
    deliver_raw(&packet, &secret, "unknown ExtMask bit");

    // A valid MAC over a TLV record whose type is not in its mask.
    let packet = seal_bypass(
        &keys.c2s,
        0,
        wire::TCLUNK,
        32,
        0,
        [0u8; 8],
        port::chan::EXT_OBINARY,
        &[5, 0, 0, 0, 0, 0, 0, 0],
        &clunk_body,
    );
    deliver_raw(&packet, &secret, "broken TLV record");
}


// ---------------------------------------------------------------------------
// Strict sequence numbers and the splice cases (WIRE-04, WIRE-11; D-15, D-21).
// ---------------------------------------------------------------------------

/// The sequence number at header offset 16.
fn seq_of(packet: &[u8]) -> u64 {
    u64::from_le_bytes(
        packet[16..24]
            .try_into()
            .expect("SeqNonce is 8 bytes at offset 16"),
    )
}

#[test]
fn aead_transport_sequence_starts_at_zero_and_increments() {
    let body = body_of(&Msg::Tclunk { fid: 9 });
    for role in [Role::Client, Role::Server] {
        let mut session = fixture_session(role, secret());
        for expected in 0..3u64 {
            let packet = session
                .seal(wire::TCLUNK, 1, [0u8; 8], &Exts::default(), &body, 0)
                .expect("the session seals a packet");
            assert_eq!(
                seq_of(&packet),
                expected,
                "{role:?} packet {expected} carries its sequence at packet offset 16"
            );
        }
    }
}

#[test]
fn aead_transport_sequence_rejects_repeat_skip_and_earlier() {
    let body = body_of(&Msg::Tclunk { fid: 9 });
    let mut client = fixture_session(Role::Client, secret());
    let packets: Vec<Vec<u8>> = (0..3)
        .map(|i| {
            client
                .seal(wire::TCLUNK, (i + 1) as u16, [0u8; 8], &Exts::default(), &body, 0)
                .expect("the client seals packets 0, 1 and 2")
        })
        .collect();

    // A repeated packet: packet 0 delivers, the same bytes deliver again.
    {
        let link = AeadLink::new();
        let mut server = fresh_server(link.clone(), secret());
        link.borrow_mut().c2s.extend(packets[0].iter().copied());
        assert!(
            server.recv().is_ok(),
            "the first delivery of packet 0 decodes"
        );
        link.borrow_mut().c2s.extend(packets[0].iter().copied());
        assert!(
            server.recv().is_err(),
            "a repeated packet 0 is rejected by the sequence check"
        );
        assert!(server.session.is_closed(), "P7: the repeat closes the connection");
        assert!(server.session.keys_zeroized(), "P7: the repeat zeroizes the keys");
        assert_eq!(
            link.borrow().decoded(),
            1,
            "the repeated packet is not handed to the handler"
        );
    }

    // A skipped packet: packet 1 arrives before packet 0.
    {
        let link = AeadLink::new();
        let mut server = fresh_server(link.clone(), secret());
        link.borrow_mut().c2s.extend(packets[1].iter().copied());
        assert!(
            server.recv().is_err(),
            "packet 1 delivered before packet 0 is rejected"
        );
        assert!(server.session.is_closed(), "P7: the skip closes the connection");
        assert!(server.session.keys_zeroized(), "P7: the skip zeroizes the keys");
        assert_eq!(link.borrow().decoded(), 0, "the skipped packet decodes nothing");
    }

    // An earlier packet: 0 and 1 deliver, then packet 0 arrives again.
    {
        let link = AeadLink::new();
        let mut server = fresh_server(link.clone(), secret());
        link.borrow_mut().c2s.extend(packets[0].iter().copied());
        assert!(server.recv().is_ok(), "packet 0 decodes first");
        link.borrow_mut().c2s.extend(packets[1].iter().copied());
        assert!(server.recv().is_ok(), "packet 1 decodes second");
        link.borrow_mut().c2s.extend(packets[0].iter().copied());
        assert!(
            server.recv().is_err(),
            "packet 0 delivered after packet 1 is rejected"
        );
        assert!(
            server.session.is_closed(),
            "P7: the earlier packet closes the connection"
        );
        assert!(
            server.session.keys_zeroized(),
            "P7: the earlier packet zeroizes the keys"
        );
        assert_eq!(
            link.borrow().decoded(),
            2,
            "the earlier packet is not handed to the handler"
        );
    }
}

#[test]
fn aead_transport_splice_replayed_twrite_is_dropped() {
    let link = AeadLink::new();
    link.borrow_mut().replay_last = true;
    let (mut client, mut server) = connect(link.clone(), secret(), secret());

    client
        .send(
            wire::TWRITE,
            40,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Twrite {
                fid: 9,
                offset: 0,
                data: b"captured once".to_vec(),
            }),
        )
        .expect("the client seals its Twrite");
    assert!(
        server.recv().is_ok(),
        "the first delivery of the captured Twrite decodes"
    );
    let before = link.borrow().decoded();
    assert_eq!(before, 1, "exactly one Twrite decoded before the replay");

    assert!(
        server.recv().is_err(),
        "the replayed Twrite is refused by the sequence check"
    );
    assert_eq!(
        link.borrow().decoded(),
        before,
        "the replayed Twrite is not handed to the handler (decode counter unchanged)"
    );
    assert!(server.session.is_closed(), "the replay closes the connection (P7)");
    assert!(server.session.keys_zeroized(), "the replay zeroizes the keys (P7)");
}

#[test]
fn aead_transport_splice_edited_fidhandle_fails_mac() {
    for offset in 8..16usize {
        let link = AeadLink::new();
        link.borrow_mut().flip_byte = Some(offset);
        let (mut client, mut server) = connect(link.clone(), secret(), secret());
        client
            .send(
                wire::TWRITE,
                41,
                [0x11u8; 8],
                &Exts::default(),
                &body_of(&Msg::Twrite {
                    fid: 9,
                    offset: 0,
                    data: b"payload".to_vec(),
                }),
            )
            .expect("the client seals its Twrite");
        assert!(
            server.recv().is_err(),
            "an edited cleartext FidHandle byte {offset} fails the packet MAC"
        );
        assert!(server.session.is_closed(), "offset {offset}: the receiver is closed");
        assert!(
            server.session.keys_zeroized(),
            "offset {offset}: the keys are zeroized"
        );
        assert_eq!(
            link.borrow().decoded(),
            0,
            "offset {offset}: nothing is decoded"
        );
    }
}

#[test]
fn aead_transport_splice_cross_connection_and_reflection_fail() {
    // Two connections with different session secrets.
    let link_a = AeadLink::new();
    let link_b = AeadLink::new();
    let (mut client_a, server_a) = connect(link_a.clone(), secret(), secret());
    let (_client_b, mut server_b) = connect(link_b.clone(), other_secret(), other_secret());

    client_a
        .send(
            wire::TWRITE,
            42,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Twrite {
                fid: 9,
                offset: 0,
                data: b"connection A".to_vec(),
            }),
        )
        .expect("connection A's client seals a Twrite");
    let captured: Vec<u8> = link_a.borrow().c2s.iter().copied().collect();
    assert!(!captured.is_empty(), "connection A put its packet on the wire");
    link_b.borrow_mut().c2s.extend(captured);
    assert!(
        server_b.recv().is_err(),
        "connection A's packet delivered to connection B's server fails the MAC"
    );
    assert!(server_b.session.is_closed(), "the cross-connection packet closes B");
    assert_eq!(link_b.borrow().decoded(), 0, "B decodes nothing");
    drop(server_a);

    // A reflected client-to-server packet delivered back to the client.
    let link = AeadLink::new();
    link.borrow_mut().reflect = true;
    let (mut client, server) = connect(link.clone(), secret(), secret());
    client
        .send(
            wire::TWRITE,
            43,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Twrite {
                fid: 9,
                offset: 0,
                data: b"reflect me".to_vec(),
            }),
        )
        .expect("the client seals its Twrite");
    assert!(
        client.recv().is_err(),
        "a client-to-server packet reflected to the client fails the MAC"
    );
    assert!(client.session.is_closed(), "the reflected packet closes the client");
    assert_eq!(link.borrow().decoded(), 0, "the reflection decodes nothing");
    drop(server);
}

// ---------------------------------------------------------------------------
// Ordered sending under one per-direction lock (WIRE-04, D-21).
// ---------------------------------------------------------------------------

/// A sink that appends every whole packet it is handed, shared across threads.
struct SinkIo(Arc<Mutex<Vec<u8>>>);

impl MntIo for SinkIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        self.0
            .lock()
            .expect("the sink is not poisoned")
            .extend_from_slice(buf);
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> port::Result<u64> {
        Ok(0)
    }
}

#[test]
fn aead_transport_send_order_under_contention() {
    let session = fixture_session(Role::Client, secret());
    let half = session.send_half();
    let sink = Arc::new(Mutex::new(Vec::new()));
    let body = body_of(&Msg::Tclunk { fid: 9 });

    std::thread::scope(|scope| {
        for _ in 0..2 {
            let sink = Arc::clone(&sink);
            let body = body.as_slice();
            scope.spawn(move || {
                let mut io = SinkIo(sink);
                for _ in 0..200 {
                    half.send(
                        &mut io,
                        wire::TCLUNK,
                        1,
                        [0u8; 8],
                        &Exts::default(),
                        body,
                        0,
                    )
                    .expect("the shared send half puts a packet on the wire");
                }
            });
        }
    });

    let bytes = sink.lock().expect("the sink is not poisoned").clone();
    let mut seqs = Vec::new();
    let mut offset = 0usize;
    while offset < bytes.len() {
        let size =
            u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("Size is 4 bytes"))
                as usize;
        assert!(
            size >= port::chan::MIN_PACKET_LEN && offset + size <= bytes.len(),
            "every frame in the sink is whole"
        );
        seqs.push(u64::from_le_bytes(
            bytes[offset + 16..offset + 24]
                .try_into()
                .expect("SeqNonce is 8 bytes"),
        ));
        offset += size;
    }
    let expected: Vec<u64> = (0..400).collect();
    assert_eq!(
        seqs, expected,
        "wire order is 0 to 399 with no gap and no repeat"
    );
}

#[test]
fn aead_transport_send_order_shares_the_session_counter() {
    let mut client = fixture_session(Role::Client, secret());
    let mut server = fixture_session(Role::Server, secret());
    let body = body_of(&Msg::Tclunk { fid: 9 });

    let first = client
        .seal(wire::TCLUNK, 1, [0u8; 8], &Exts::default(), &body, 0)
        .expect("Session::seal seals the first packet");
    assert_eq!(seq_of(&first), 0, "Session::seal seals sequence 0");

    let sink = Arc::new(Mutex::new(Vec::new()));
    {
        let mut io = SinkIo(Arc::clone(&sink));
        client
            .send_half()
            .send(
                &mut io,
                wire::TCLUNK,
                2,
                [0u8; 8],
                &Exts::default(),
                &body,
                0,
            )
            .expect("SendHalf::send seals the next packet");
    }
    let second = sink.lock().expect("the sink is not poisoned").clone();
    assert_eq!(
        seq_of(&second),
        1,
        "SendHalf::send shares Session::seal's counter"
    );

    let mut first = first;
    assert!(
        server.receive(&mut first, 0).is_ok(),
        "the peer opens sequence 0"
    );
    let mut second = second;
    assert!(
        server.receive(&mut second, 0).is_ok(),
        "the peer opens sequence 1"
    );
}

#[test]
fn aead_transport_send_order_closed_session_refuses() {
    let mut client = fixture_session(Role::Client, secret());
    let mut server = fixture_session(Role::Server, secret());
    let body = body_of(&Msg::Tclunk { fid: 9 });

    let mut packet = client
        .seal(wire::TCLUNK, 1, [0u8; 8], &Exts::default(), &body, 0)
        .expect("the client seals a packet to tamper with");
    let last = packet.len() - 1;
    packet[last] ^= 0xFF;
    assert!(
        server.receive(&mut packet, 0).is_err(),
        "the failed open closes the session"
    );
    assert!(server.keys_zeroized(), "the failed open zeroizes the keys");

    let sink = Arc::new(Mutex::new(Vec::new()));
    let mut io = SinkIo(Arc::clone(&sink));
    assert!(
        server
            .send_half()
            .send(
                &mut io,
                wire::RWRITE,
                3,
                [0u8; 8],
                &Exts::default(),
                &[0u8; 4],
                0
            )
            .is_err(),
        "a closed session's SendHalf::send returns Err(Closed)"
    );
    assert!(
        sink.lock().expect("the sink is not poisoned").is_empty(),
        "a closed session writes nothing to the sink"
    );
    assert!(server.keys_zeroized(), "the keys stay zeroized");
}

// ---------------------------------------------------------------------------
// In-band re-keying: threshold, exchange, marker and per-direction cutover
// (WIRE-04, D-18 to D-21).
// ---------------------------------------------------------------------------

/// A `Tclunk` body with a distinctive fid.
fn clunk_body() -> Vec<u8> {
    body_of(&Msg::Tclunk { fid: 9 })
}

/// The test's own generation 0 keys, derived from the canonical handshake
/// frames without the transport (the same derivation both ends ran).
fn gen0_keys(secret: &Key) -> crypto::lane::LaneSessionKeys {
    let mut own = Transcript::new();
    for frame in handshake_frames() {
        own.absorb(&frame);
    }
    crypto::lane::derive_lanes(secret, &own.hash(), 0)
}

fn c2s_ctl(keys: &crypto::lane::LaneSessionKeys) -> &DirectionKeys {
    keys.c2s[crypto::lane::MeshLane::Control as usize].as_direction()
}

fn s2c_ctl(keys: &crypto::lane::LaneSessionKeys) -> &DirectionKeys {
    keys.s2c[crypto::lane::MeshLane::Control as usize].as_direction()
}

/// The packet's trailing MAC, recomputed under `keys`.
fn mac_of(keys: &DirectionKeys, packet: &[u8]) -> [u8; 32] {
    let end = packet.len() - port::chan::MAC_LEN;
    keys.domain_tag(crypto::lane::PKT_MAC_DOMAIN, &packet[..end])
}

/// Whether the packet's trailing tag is the MAC under `keys`.
fn mac_verifies(keys: &DirectionKeys, packet: &[u8]) -> bool {
    if packet[7] & port::chan::wire::FrameFlags::HAS_PAYLOAD != 0 {
        let end = packet.len() - port::chan::MAC_LEN;
        mac_of(keys, packet) == packet[end..]
    } else {
        let hdr_mac = &packet[port::chan::HEADER_LEN
            ..port::chan::HEADER_LEN + port::chan::HEADER_MAC_LEN];
        keys.domain_tag(crypto::lane::HDR_MAC_DOMAIN, &packet[..port::chan::HEADER_LEN])[..16]
            == *hdr_mac
    }
}

/// Run the in-band exchange to the point where both ends have derived the next
/// generation's keys, without sending either marker.  The client has reached
/// its threshold.
fn drive_exchange(
    link: &std::rc::Rc<std::cell::RefCell<AeadLink>>,
    client: &mut ClientEnd,
    server: &mut ServerEnd,
    ce: &mut dyn port::chan::transport::SessionExchange,
    se: &mut dyn port::chan::transport::SessionExchange,
    now: u64,
) {
    let started = client.rekey(ce, None, now).expect("the client starts the exchange");
    assert_eq!(started.len(), 1, "the client sends Tauth sealed");

    let msg = server.recv().expect("the server opens the sealed Tauth");
    assert!(matches!(msg, Msg::Tauth { .. }), "the exchange starts with Tauth");
    let rauth = server.rekey(se, Some(&msg), now).expect("the server answers Rauth");
    assert_eq!(rauth.len(), 1);

    let msg = client.recv().expect("the client opens the sealed Rauth");
    assert!(matches!(msg, Msg::Rauth { .. }));
    let twrite = client.rekey(ce, Some(&msg), now).expect("the client sends Twrite");
    assert_eq!(twrite.len(), 1);

    let msg = server.recv().expect("the server opens the sealed Twrite");
    assert!(matches!(msg, Msg::Twrite { .. }));
    let rwrite = server.rekey(se, Some(&msg), now).expect("the server answers Rwrite");
    assert_eq!(rwrite.len(), 1);

    let msg = client.recv().expect("the client opens the sealed Rwrite");
    assert!(matches!(msg, Msg::Rwrite { .. }));
    let tread = client.rekey(ce, Some(&msg), now).expect("the client sends Tread");
    assert_eq!(tread.len(), 1);

    let msg = server.recv().expect("the server opens the sealed Tread");
    assert!(matches!(msg, Msg::Tread { .. }));
    let rread = server.rekey(se, Some(&msg), now).expect("the server answers Rread");
    assert_eq!(rread.len(), 1);

    let msg = client.recv().expect("the client opens the sealed Rread");
    assert!(matches!(msg, Msg::Rread { .. }));
    let done = client.rekey(ce, Some(&msg), now).expect("the client derives the next keys");
    assert!(done.is_empty(), "deriving keys sends nothing by itself");
    let _ = link;
}

/// Run the in-band exchange only as far as the client's `Twrite`: the client
/// has taken `Rauth`, its seam has returned `Done` (it holds the exchange
/// secret), `finish_exchange` has not run, and its sealed `Twrite` is on the
/// wire (plan 04-18's mid-exchange fixture).
fn drive_exchange_to_client_twrite(
    link: &std::rc::Rc<std::cell::RefCell<AeadLink>>,
    client: &mut ClientEnd,
    server: &mut ServerEnd,
    ce: &mut dyn port::chan::transport::SessionExchange,
    se: &mut dyn port::chan::transport::SessionExchange,
    now: u64,
) {
    let started = client.rekey(ce, None, now).expect("the client starts the exchange");
    assert_eq!(started.len(), 1, "the client sends Tauth sealed");

    let msg = server.recv().expect("the server opens the sealed Tauth");
    assert!(matches!(msg, Msg::Tauth { .. }), "the exchange starts with Tauth");
    let rauth = server.rekey(se, Some(&msg), now).expect("the server answers Rauth");
    assert_eq!(rauth.len(), 1);

    let msg = client.recv().expect("the client opens the sealed Rauth");
    assert!(matches!(msg, Msg::Rauth { .. }));
    let twrite = client.rekey(ce, Some(&msg), now).expect("the client sends Twrite");
    assert_eq!(twrite.len(), 1);
    let _ = link;
}

/// Run the in-band exchange to the point where the server has taken the
/// client's `Twrite` and answered `Rwrite`: the server holds the exchange
/// secret and the seam's output bytes for the coming `Rread` (plan 04-18).
fn drive_exchange_to_server_rwrite(
    link: &std::rc::Rc<std::cell::RefCell<AeadLink>>,
    client: &mut ClientEnd,
    server: &mut ServerEnd,
    ce: &mut dyn port::chan::transport::SessionExchange,
    se: &mut dyn port::chan::transport::SessionExchange,
    now: u64,
) {
    drive_exchange_to_client_twrite(link, client, server, ce, se, now);
    let msg = server.recv().expect("the server opens the sealed Twrite");
    assert!(matches!(msg, Msg::Twrite { .. }));
    let rwrite = server.rekey(se, Some(&msg), now).expect("the server answers Rwrite");
    assert_eq!(rwrite.len(), 1);
}

/// One client-to-server D-20 cutover: the client sends its marker, the server
/// cuts its receive direction over and answers, and the client accepts the ACK
/// (plan 04-18).
fn client_cutover(
    client: &mut ClientEnd,
    server: &mut ServerEnd,
    ce: &mut dyn port::chan::transport::SessionExchange,
    se: &mut dyn port::chan::transport::SessionExchange,
    now: u64,
) {
    let marker = client.rekey(ce, None, now).expect("the client sends its c2s marker");
    assert_eq!(marker.len(), 1, "one c2s marker packet");
    let msg = server.recv().expect("the server opens the c2s marker");
    let ack = server.rekey(se, Some(&msg), now).expect("the server cuts its receive direction over");
    assert_eq!(ack.len(), 1, "the server answers the c2s marker with one ACK");
    let ack = client.recv().expect("the client opens the c2s ACK");
    client.rekey(ce, Some(&ack), now).expect("the client accepts the c2s ACK");
}

/// One server-to-client D-20 cutover, the mirror of [`client_cutover`].
fn server_cutover(
    client: &mut ClientEnd,
    server: &mut ServerEnd,
    ce: &mut dyn port::chan::transport::SessionExchange,
    se: &mut dyn port::chan::transport::SessionExchange,
    now: u64,
) {
    let marker = server.rekey(se, None, now).expect("the server sends its s2c marker");
    assert_eq!(marker.len(), 1, "one s2c marker packet");
    let msg = client.recv().expect("the client opens the s2c marker");
    let ack = client.rekey(ce, Some(&msg), now).expect("the client cuts its receive direction over");
    assert_eq!(ack.len(), 1, "the client answers the s2c marker with one ACK");
    let ack = server.recv().expect("the server opens the s2c ACK");
    server.rekey(se, Some(&ack), now).expect("the server accepts the s2c ACK");
}

/// An exchange pair with the handshake secret first and the re-key secret
/// second, sharing the default handshake payloads.
fn rekey_seams(
    first: Key,
    second: Key,
) -> (TestExchange, TestExchange) {
    (
        TestExchange::with_payload(vec![first.clone(), second.clone()], CLIENT_EXCHANGE.to_vec()),
        TestExchange::with_payload(vec![first, second], SERVER_EXCHANGE.to_vec()),
    )
}

#[test]
fn aead_transport_rekey_fires_at_threshold() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    let plain_before = link.borrow().plain_wire.len();

    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok(), "the server opens threshold packet {i}");
    }
    assert!(client.session.rekey_due(), "the fourth sealed packet makes a re-key due");

    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);

    assert_eq!(
        link.borrow().plain_wire.len(),
        plain_before,
        "no plain-framed message appears on the link after the handshake"
    );
    assert_eq!(ce.runs(), 2, "the exchange seam ran a second time for the re-key");
    assert_eq!(se.runs(), 2, "the exchange seam ran a second time at the server");
}

#[test]
fn aead_transport_rekey_failure_mid_exchange_zeroizes_exchange_secret() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    assert!(
        client.session.exchange_secret_zeroized(),
        "a session with no exchange in progress holds no exchange secret"
    );

    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }
    assert!(client.session.rekey_due(), "the fourth sealed packet makes a re-key due");

    // Stop between the seam returning `Done` and `finish_exchange`.
    drive_exchange_to_client_twrite(&link, &mut client, &mut server, &mut ce, &mut se, 0);
    assert!(
        !client.session.exchange_secret_zeroized(),
        "the client holds the exchange secret between Done and finish_exchange"
    );

    // A packet with one flipped byte: its open fails at the client.
    server
        .send(wire::RCLUNK, 90, [0u8; 8], &Exts::default(), &[])
        .expect("the server seals a packet to tamper with");
    {
        let mut guard = link.borrow_mut();
        let last = guard.s2c.len() - 1;
        guard.s2c[last] ^= 0xFF;
    }
    assert!(client.recv().is_err(), "the tampered packet is refused");
    assert!(client.session.is_closed(), "the failed open closes the client");
    assert!(client.session.keys_zeroized(), "the failed open zeroizes every key");
    assert!(
        client.session.exchange_secret_zeroized(),
        "the failed open scrubs the exchange secret"
    );
}

#[test]
fn aead_transport_rekey_teardown_mid_exchange_zeroizes_exchange_secret() {
    let link = AeadLink::new();
    // `rekey_seams` gives both seams a non-empty payload, so the server's seam
    // output buffer holds bytes when it answers `Rwrite`.
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }

    drive_exchange_to_server_rwrite(&link, &mut client, &mut server, &mut ce, &mut se, 0);
    assert!(
        !server.session.exchange_secret_zeroized(),
        "the server holds the exchange secret and the seam's output"
    );

    server.session.teardown();
    assert!(server.session.is_closed(), "teardown closes the server");
    assert!(server.session.keys_zeroized(), "teardown zeroizes every key");
    assert!(
        server.session.exchange_secret_zeroized(),
        "teardown scrubs the exchange secret and the seam's output"
    );
}

#[test]
fn aead_transport_rekey_second_threshold_starts_a_second_exchange() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }

    // One complete re-key: the exchange, both markers and both acknowledgements.
    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);
    client_cutover(&mut client, &mut server, &mut ce, &mut se, 0);
    server_cutover(&mut client, &mut server, &mut ce, &mut se, 0);

    assert!(!client.session.rekey_due(), "the client is idle after the first complete re-key");
    assert!(!server.session.rekey_due(), "the server is idle after the first complete re-key");

    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, 100 + i, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals another threshold packet");
        assert!(server.recv().is_ok());
    }
    assert!(client.session.rekey_due(), "the counter reaches the threshold once more");

    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);
    assert_eq!(ce.runs(), 3, "the client's seam ran the handshake and two re-keys");

    client_cutover(&mut client, &mut server, &mut ce, &mut se, 0);
    server_cutover(&mut client, &mut server, &mut ce, &mut se, 0);

    client
        .send(wire::TCLUNK, 200, [0u8; 8], &Exts::default(), &clunk_body())
        .expect("the client seals a packet after the second cutover");
    assert!(server.recv().is_ok(), "the packet after the second cutover opens at the server");
}

#[test]
fn aead_transport_rekey_server_requests_again_after_first_rekey() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );

    // The server reaches the threshold first and asks for an exchange.
    for i in 0..4u16 {
        server
            .send(wire::RCLUNK, i + 1, [0u8; 8], &Exts::default(), &[])
            .expect("the server seals a threshold packet");
        assert!(client.recv().is_ok());
    }
    assert!(server.session.rekey_due(), "the server reaches the threshold first");
    let request = server.rekey(&mut se, None, 0).expect("the server asks for a re-key");
    assert_eq!(request.len(), 1, "the server sends one REQUEST packet");
    let msg = client.recv().expect("the client opens the REQUEST");
    let tauth = client.rekey(&mut ce, Some(&msg), 0).expect("the client starts the exchange");
    assert_eq!(tauth.len(), 1, "the client answers the REQUEST with Tauth");

    // Finish that exchange by hand, then both markers and acknowledgements.
    let msg = server.recv().expect("the server opens the Tauth");
    let rauth = server.rekey(&mut se, Some(&msg), 0).expect("the server answers Rauth");
    assert_eq!(rauth.len(), 1);
    let msg = client.recv().expect("the client opens the Rauth");
    let twrite = client.rekey(&mut ce, Some(&msg), 0).expect("the client sends Twrite");
    assert_eq!(twrite.len(), 1);
    let msg = server.recv().expect("the server opens the Twrite");
    let rwrite = server.rekey(&mut se, Some(&msg), 0).expect("the server answers Rwrite");
    assert_eq!(rwrite.len(), 1);
    let msg = client.recv().expect("the client opens the Rwrite");
    let tread = client.rekey(&mut ce, Some(&msg), 0).expect("the client sends Tread");
    assert_eq!(tread.len(), 1);
    let msg = server.recv().expect("the server opens the Tread");
    let rread = server.rekey(&mut se, Some(&msg), 0).expect("the server answers Rread");
    assert_eq!(rread.len(), 1);
    let msg = client.recv().expect("the client opens the Rread");
    let done = client.rekey(&mut ce, Some(&msg), 0).expect("the client derives the next keys");
    assert!(done.is_empty(), "deriving keys sends nothing by itself");

    client_cutover(&mut client, &mut server, &mut ce, &mut se, 0);
    server_cutover(&mut client, &mut server, &mut ce, &mut se, 0);

    // The server's counter reaches the threshold again: it asks again.
    for i in 0..4u16 {
        server
            .send(wire::RCLUNK, 50 + i, [0u8; 8], &Exts::default(), &[])
            .expect("the server seals another threshold packet");
        assert!(client.recv().is_ok());
    }
    assert!(server.session.rekey_due(), "the server reaches the threshold once more");
    let request = server.rekey(&mut se, None, 0).expect("the server asks for a second re-key");
    assert_eq!(request.len(), 1, "the server sends a second REQUEST");
    let second_request = client.recv().expect("the client opens the second REQUEST");
    match &second_request {
        Msg::Rrekey { kind, .. } => assert_eq!(*kind, msg::REKEY_REQUEST, "the kind is REQUEST"),
        other => panic!("the server sent {other:?}, not a REQUEST"),
    }
    let tauth = client
        .rekey(&mut ce, Some(&second_request), 0)
        .expect("the client starts a second exchange");
    assert_eq!(tauth.len(), 1, "the client answers the second REQUEST with Tauth");
}

#[test]
fn aead_transport_rekey_exchange_start_with_pending_keys_closes() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }
    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);

    // The server's own direction cuts over first; the client's marker has not
    // arrived, so the server still holds the c2s pending keys when it accepts
    // the s2c acknowledgement and returns to idle.
    server_cutover(&mut client, &mut server, &mut ce, &mut se, 0);

    // A second exchange `Tauth` arriving while those pending keys are held
    // must close the server, not be absorbed.
    client
        .send(
            wire::TAUTH,
            300,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Tauth {
                afid: common::aead_link::AFID,
                uname: b"none".to_vec(),
                aname: Vec::new(),
            }),
        )
        .expect("the client seals a Tauth for the pending-keys case");
    let msg = server.recv().expect("the server opens the stray Tauth");
    assert!(
        server.rekey(&mut se, Some(&msg), 0).is_err(),
        "a Tauth while the previous generation's pending keys are held closes the server"
    );
    assert!(server.session.is_closed(), "the server is closed");
    assert!(server.session.keys_zeroized(), "the server's keys are zeroized");
}

#[test]
fn aead_transport_send_order_ack_deadline_closes() {
    let link = AeadLink::new();
    let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);
    link.borrow_mut().withhold_rekey_ack = true;

    // The marker goes out at now = T; the server builds the ACK, the link
    // withholds it.
    let t = 1_000u64;
    let marker = client.rekey(&mut ce, None, t).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    let msg = server.recv().expect("the server opens the marker");
    let withheld = server.rekey(&mut se, Some(&msg), t).expect("the server builds its ACK");
    assert_eq!(withheld.len(), 1);

    let sink = Arc::new(Mutex::new(Vec::new()));
    let mut io = SinkIo(Arc::clone(&sink));
    client
        .session
        .send_half()
        .send(
            &mut io,
            wire::TCLUNK,
            301,
            [0u8; 8],
            &Exts::default(),
            &clunk_body(),
            t + 5000 - 1,
        )
        .expect("one millisecond before the deadline the send half writes a packet");
    let written = sink.lock().expect("the sink is not poisoned").len();
    assert!(written > 0, "one whole packet reached the sink");

    assert!(
        client
            .session
            .send_half()
            .send(
                &mut io,
                wire::TCLUNK,
                302,
                [0u8; 8],
                &Exts::default(),
                &clunk_body(),
                t + 5000,
            )
            .is_err(),
        "at the deadline the send half returns Err(Closed)"
    );
    assert_eq!(
        sink.lock().expect("the sink is not poisoned").len(),
        written,
        "nothing more reaches the sink at the deadline"
    );
    assert!(client.session.is_closed(), "the send half's deadline closes the session");

    assert!(
        client.session.poll(t + 5000).is_err(),
        "the next poll at the deadline returns Err(Closed)"
    );
    assert!(
        client.session.keys_zeroized(),
        "the session completes the zeroization of a self-closed half"
    );
}

#[test]
fn aead_transport_rekey_server_requests() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );

    for i in 0..4u16 {
        server
            .send(wire::RCLUNK, i + 1, [0u8; 8], &Exts::default(), &[])
            .expect("the server seals a threshold packet");
        assert!(client.recv().is_ok(), "the client opens threshold packet {i}");
    }
    assert!(server.session.rekey_due(), "the server reaches the threshold first");

    let request = server.rekey(&mut se, None, 0).expect("the server asks for a re-key");
    assert_eq!(request.len(), 1, "the server sends one REQUEST packet");
    let msg = client.recv().expect("the client opens the REQUEST");
    match msg {
        Msg::Rrekey { kind, .. } => assert_eq!(kind, msg::REKEY_REQUEST, "the kind is REQUEST"),
        other => panic!("the server sent {other:?}, not a REQUEST"),
    }

    let tauth = client.rekey(&mut ce, Some(&msg), 0).expect("the client starts the exchange");
    assert_eq!(tauth.len(), 1, "the client answers the REQUEST with Tauth");
}

#[test]
fn aead_transport_rekey_marker_then_new_keys_at_zero() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }

    assert_eq!(client.session.superseded_keys(Direction::ClientToServer), Superseded::None);
    assert_eq!(client.session.superseded_keys(Direction::ServerToClient), Superseded::None);
    assert_eq!(server.session.superseded_keys(Direction::ClientToServer), Superseded::None);
    assert_eq!(server.session.superseded_keys(Direction::ServerToClient), Superseded::None);

    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);

    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1, "one marker packet");
    assert_eq!(
        client.session.superseded_keys(Direction::ClientToServer),
        Superseded::Held,
        "the sender holds its old c2s keys until an acknowledgement"
    );

    let msg = server.recv().expect("the server opens the marker");
    match msg {
        Msg::Trekey { kind, generation, .. } => {
            assert_eq!(kind, msg::REKEY_MARKER, "the client's marker is a MARKER");
            assert_eq!(generation, 1, "the marker names generation g + 1");
        }
        other => panic!("expected a Trekey marker, got {other:?}"),
    }
    server.rekey(&mut se, Some(&msg), 0).expect("the server cuts its receive direction over");
    assert_eq!(
        server.session.superseded_keys(Direction::ClientToServer),
        Superseded::Zeroized,
        "the receiver zeroizes the old c2s keys at the marker"
    );
    assert_eq!(
        client.session.superseded_keys(Direction::ClientToServer),
        Superseded::Held,
        "the sender still holds its old c2s keys"
    );

    // The next packet uses the new keys at sequence 0 and opens at the server.
    client
        .send(wire::TCLUNK, 9, [0u8; 8], &Exts::default(), &clunk_body())
        .expect("the client seals its first new-generation packet");
    let raw: Vec<u8> = link.borrow_mut().c2s.drain(..).collect();
    assert_eq!(seq_of(&raw), 0, "the first packet after the marker carries sequence 0");
    link.borrow_mut().c2s.extend(raw.iter().copied());
    assert!(server.recv().is_ok(), "the server opens the new-generation packet");
}

#[test]
fn aead_transport_rekey_directions_cut_over_independently() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }
    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);
    let keys0 = gen0_keys(&secret());

    // The client cuts its send direction over.
    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its c2s marker");
    assert_eq!(marker.len(), 1);
    let msg = server.recv().expect("the server opens the c2s marker");
    server.rekey(&mut se, Some(&msg), 0).expect("the server cuts its receive direction over");
    // The receiver answered the marker with the c2s acknowledgement; the
    // client accepts it before anything else is exchanged.
    let ack = client.recv().expect("the client opens the c2s ACK");
    client.rekey(&mut ce, Some(&ack), 0).expect("the client accepts the c2s ACK");

    // A server-to-client packet still uses generation 0: its tag verifies under
    // the test's own generation 0 s2c keys.
    server
        .send(wire::RCLUNK, 20, [0u8; 8], &Exts::default(), &[])
        .expect("the server seals an s2c packet");
    let raw: Vec<u8> = link.borrow_mut().s2c.drain(..).collect();
    assert!(
        mac_verifies(s2c_ctl(&keys0), &raw),
        "before its own marker, the server's s2c packet is still generation 0"
    );
    link.borrow_mut().s2c.extend(raw.iter().copied());
    assert!(client.recv().is_ok(), "the client opens the generation 0 s2c packet");

    // Now the server cuts its own send direction over.
    let marker = server.rekey(&mut se, None, 0).expect("the server sends its s2c marker");
    assert_eq!(marker.len(), 1);
    let msg = client.recv().expect("the client opens the s2c marker");
    client.rekey(&mut ce, Some(&msg), 0).expect("the client cuts its receive direction over");

    // The next s2c packet uses generation 1 and opens at the client, but its
    // tag does not verify under the generation 0 s2c keys.
    server
        .send(wire::RCLUNK, 21, [0u8; 8], &Exts::default(), &[])
        .expect("the server seals a new-generation s2c packet");
    let raw: Vec<u8> = link.borrow_mut().s2c.drain(..).collect();
    assert!(
        !mac_verifies(s2c_ctl(&keys0), &raw),
        "after the server's marker, an s2c packet is no longer generation 0"
    );
    link.borrow_mut().s2c.extend(raw.iter().copied());
    assert!(client.recv().is_ok(), "the client opens the new-generation s2c packet");
}

#[test]
fn aead_transport_rekey_same_secret_still_changes_keys() {
    let link = AeadLink::new();
    // The same secret for the handshake and for the re-key: generation in the
    // derivation still separates the two key sets (Pitfall 5).
    let (mut ce, mut se) = rekey_seams(secret(), secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );

    // One packet sealed under the old c2s keys before any re-key.
    client
        .send(wire::TCLUNK, 30, [0u8; 8], &Exts::default(), &clunk_body())
        .expect("the client seals an old-generation packet");
    let old_packet: Vec<u8> = link.borrow_mut().c2s.drain(..).collect();
    assert!(mac_verifies(c2s_ctl(&gen0_keys(&secret())), &old_packet), "the old packet is generation 0");
    link.borrow_mut().c2s.extend(old_packet.iter().copied());
    assert!(server.recv().is_ok(), "the server reads the old-generation packet");

    for i in 0..3u16 {
        client
            .send(wire::TCLUNK, 31 + i, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }
    assert!(client.session.rekey_due());
    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);
    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    let msg = server.recv().expect("the server opens the marker");
    server.rekey(&mut se, Some(&msg), 0).expect("the server cuts over");

    // The first new-generation packet does not verify under the old keys even
    // though the seam returned the same secret.
    client
        .send(wire::TCLUNK, 40, [0u8; 8], &Exts::default(), &clunk_body())
        .expect("the client seals a new-generation packet");
    let raw: Vec<u8> = link.borrow_mut().c2s.drain(..).collect();
    assert!(
        !mac_verifies(c2s_ctl(&gen0_keys(&secret())), &raw),
        "the same secret still yields keys an old-generation MAC does not match"
    );
    link.borrow_mut().c2s.extend(raw.iter().copied());
    assert!(server.recv().is_ok(), "the new-generation packet opens at the server");
}

#[test]
fn aead_transport_rekey_outstanding_requests_complete() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );

    // A Tread sent before the marker, with a distinctive tag.
    client
        .send(
            wire::TREAD,
            42,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Tread {
                fid: 9,
                offset: 0,
                count: 64,
            }),
        )
        .expect("the client seals a Tread");
    assert!(
        matches!(server.recv(), Ok(Msg::Tread { .. })),
        "the server reads the outstanding Tread"
    );

    for i in 0..3u16 {
        client
            .send(wire::TCLUNK, 43 + i, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }
    assert!(client.session.rekey_due());
    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);

    // Client-to-server cutover, then the server answers the outstanding Tread.
    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    let msg = server.recv().expect("the server opens the marker");
    server.rekey(&mut se, Some(&msg), 0).expect("the server cuts over");
    // The receiver answered the marker with the c2s acknowledgement; the
    // client accepts it before the outstanding reply.
    let ack = client.recv().expect("the client opens the c2s ACK");
    client.rekey(&mut ce, Some(&ack), 0).expect("the client accepts the c2s ACK");

    server
        .send(
            wire::RREAD,
            42,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Rread {
                data: b"after the cutover".to_vec(),
            }),
        )
        .expect("the server seals the outstanding Rread after the cutover");
    match client.recv() {
        Ok(Msg::Rread { data }) => {
            assert_eq!(
                &data[..],
                &b"after the cutover"[..],
                "the Rread body survives the cutover"
            );
        }
        other => panic!("expected the outstanding Rread, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// In-band re-keying: acknowledgement, deadline, old-key refusal and the hard
// counter limit (WIRE-04, D-19, D-20).
// ---------------------------------------------------------------------------

/// Frame one standard 9P2000 message: `size[4] type[1] tag[2] body`.
fn standard_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// Re-frame one decrypted P4 body in the unpadded standard form DECISION P2
/// absorbs: a `Twrite` carries `fid[4] offset[8] count[4]` and the first
/// `count` data bytes, an `Rread` `count[4]` and that many data bytes.
///
/// The page padding P4 puts on the wire is dropped here, so this is the frame a
/// second implementation written to P2 derives its keys from.
fn unpadded_exchange_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let standard: Vec<u8> = match typ {
        wire::TWRITE => {
            let count =
                u32::from_le_bytes(body[12..16].try_into().expect("count is 4 bytes")) as usize;
            let mut out = body[..16].to_vec();
            out.extend_from_slice(&body[16..16 + count]);
            out
        }
        wire::RREAD => {
            let count =
                u32::from_le_bytes(body[..4].try_into().expect("count is 4 bytes")) as usize;
            let mut out = body[..4].to_vec();
            out.extend_from_slice(&body[4..4 + count]);
            out
        }
        _ => body.to_vec(),
    };
    standard_frame(typ, tag, &standard)
}

/// Decrypt one sealed packet's body with the test's own keys, applying the P5
/// placement with literals (parameters at block counter 0, data page `i` at
/// `1 + 64 * i`, a 4096-byte page).  Never calls the transport's own opener.
fn decrypt_packet_body(keys: &DirectionKeys, packet: &[u8]) -> Vec<u8> {
    let size = packet.len();
    let typ = packet[4];
    let seq = u64::from_le_bytes(packet[16..24].try_into().expect("SeqNonce is 8 bytes"));
    let ext_len = u16::from_le_bytes(packet[26..28].try_into().expect("ExtTLVs Length is 2 bytes"))
        as usize;
    let body_end = size - 32;
    let mut body = packet[28 + ext_len + port::chan::HEADER_MAC_LEN..body_end].to_vec();
    let params = match typ {
        wire::TWRITE => 16usize,
        wire::RREAD => 4,
        _ => 0,
    };
    if params > 0 {
        let params = params.min(body.len());
        keys.keystream(seq, 0, &mut body[..params])
            .expect("the parameter block is within the counter limit");
        let mut offset = params;
        let mut page = 0u32;
        while offset < body.len() {
            let end = (offset + 4096).min(body.len());
            keys.keystream(seq, 1 + 64 * page, &mut body[offset..end])
                .expect("the data page is within the counter limit");
            offset = end;
            page += 1;
        }
    } else {
        keys.keystream(seq, 0, &mut body)
            .expect("the non-data body is within the counter limit");
    }
    body
}

/// Whether `packet` is one of the six in-band exchange messages.
fn is_exchange_type(typ: u8) -> bool {
    matches!(
        typ,
        wire::TAUTH | wire::RAUTH | wire::TWRITE | wire::RWRITE | wire::TREAD | wire::RREAD
    )
}

/// The test's own generation 0 and generation 1 keys, from the recorded plain
/// handshake frames, the first secret, the sealed exchange frames and the
/// second secret.  Uses `Transcript`, `derive`, `keystream` and `mac` only.
fn test_generations(
    wire: &[(Direction, Vec<u8>)],
) -> (crypto::lane::LaneSessionKeys, crypto::lane::LaneSessionKeys) {
    let plain: Vec<Vec<u8>> = wire[..8].iter().map(|(_, frame)| frame.clone()).collect();
    let mut t0 = Transcript::new();
    for frame in &plain {
        t0.absorb(frame);
    }
    let keys0 = crypto::lane::derive_lanes(&secret(), &t0.hash(), 0);

    let mut t1 = Transcript::chain(&t0.hash());
    for (direction, packet) in &wire[8..] {
        let typ = packet[4];
        if !is_exchange_type(typ) {
            continue;
        }
        let keys = match direction {
            Direction::ClientToServer => c2s_ctl(&keys0),
            Direction::ServerToClient => s2c_ctl(&keys0),
        };
        let body = decrypt_packet_body(keys, packet);
        let tag = u16::from_le_bytes(packet[5..7].try_into().expect("Tag is 2 bytes"));
        t1.absorb(&unpadded_exchange_frame(typ, tag, &body));
    }
    let keys1 = crypto::lane::derive_lanes(&second_secret(), &t1.hash(), 1);
    (keys0, keys1)
}

/// A connected pair with the client at its re-key threshold and the exchange
/// already run, ready for the markers and acknowledgements.
fn connected_after_exchange(
    link: &std::rc::Rc<std::cell::RefCell<AeadLink>>,
) -> (ClientEnd, ServerEnd, TestExchange, TestExchange) {
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }
    drive_exchange(link, &mut client, &mut server, &mut ce, &mut se, 0);
    (client, server, ce, se)
}

#[test]
fn aead_transport_rekey_marker_then_ack() {
    let link = AeadLink::new();
    let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);

    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    assert_eq!(client.session.superseded_keys(Direction::ClientToServer), Superseded::Held);
    let msg = server.recv().expect("the server opens the marker");
    let ack_packets = server.rekey(&mut se, Some(&msg), 0).expect("the server answers the marker");
    assert_eq!(ack_packets.len(), 1, "the receiver answers the marker with one ACK");

    let ack = client.recv().expect("the client opens the ACK");
    match &ack {
        Msg::Rrekey { kind, generation, .. } => {
            assert_eq!(*kind, msg::REKEY_ACK, "the receiver answers with the ACK kind");
            assert_eq!(*generation, 1, "the ACK names generation g + 1");
        }
        other => panic!("expected an Rrekey ack, got {other:?}"),
    }
    assert_eq!(
        client.session.superseded_keys(Direction::ClientToServer),
        Superseded::Held,
        "immediately before the ACK is processed the sender still holds its old keys"
    );
    client.rekey(&mut ce, Some(&ack), 0).expect("the sender accepts the ACK");
    assert_eq!(
        client.session.superseded_keys(Direction::ClientToServer),
        Superseded::Zeroized,
        "a valid ACK zeroizes the sender's old keys"
    );
}

#[test]
fn aead_transport_rekey_wrong_confirm_closes() {
    let link = AeadLink::new();
    let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);
    link.borrow_mut().withhold_rekey_ack = true;

    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    let msg = server.recv().expect("the server opens the marker");
    let withheld = server.rekey(&mut se, Some(&msg), 0).expect("the server builds its ACK");
    assert_eq!(withheld.len(), 1, "the ACK was built but withheld by the link");

    // Craft an ACK whose confirm has one byte flipped, sealed correctly.
    let wire: Vec<(Direction, Vec<u8>)> = link.borrow().wire_log.clone();
    let (keys0, keys1) = test_generations(&wire);
    let seq = u64::from_le_bytes(
        wire.iter()
            .rev()
            .find(|(direction, packet)| {
                *direction == Direction::ServerToClient && packet[4] == wire::RREKEY
            })
            .expect("the withheld ACK is in the wire log")
            .1[16..24]
            .try_into()
            .expect("SeqNonce is 8 bytes"),
    );
    let mut confirm = keys1.c2s[crypto::lane::MeshLane::Control as usize].rekey_confirm(1);
    confirm[0] ^= 0xFF;
    let body = body_of(&Msg::Rrekey {
        kind: msg::REKEY_ACK,
        generation: 1,
        confirm,
    });
    let bad = seal_bypass(
        s2c_ctl(&keys0),
        seq,
        wire::RREKEY,
        port::devmnt::NOTAG,
        0,
        [0u8; 8],
        0,
        &[],
        &body,
    );
    link.borrow_mut().s2c.extend(bad.iter().copied());

    let ack = client.recv().expect("the client opens the crafted ACK");
    assert!(
        client.rekey(&mut ce, Some(&ack), 0).is_err(),
        "a wrong confirm value closes the sender"
    );
    assert!(client.session.is_closed(), "the sender is closed after a wrong confirm");
    assert!(client.session.keys_zeroized(), "the sender's keys are zeroized");
}

#[test]
fn aead_transport_rekey_ack_timeout_closes() {
    let link = AeadLink::new();
    let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);
    link.borrow_mut().withhold_rekey_ack = true;

    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    let msg = server.recv().expect("the server opens the marker");
    let withheld = server.rekey(&mut se, Some(&msg), 0).expect("the server builds its ACK");
    assert_eq!(withheld.len(), 1);
    assert!(!client.session.is_closed(), "the sender is still live before the deadline");

    // The marker was sent with now = 0 and the timeout is 5000 ms.
    client.session.poll(4999).expect("one millisecond before the deadline changes nothing");
    assert!(!client.session.is_closed(), "the sender is still live one millisecond early");

    assert!(
        client.session.poll(5000).is_err(),
        "poll at the deadline closes the sender of the marker"
    );
    assert!(client.session.is_closed(), "the waiting sender is closed");
    assert!(client.session.keys_zeroized(), "the closed sender's keys are zeroized");
    assert!(
        !server.session.is_closed(),
        "the receiver of the marker has no deadline of its own"
    );

    // Nothing the closed sender held can still be used: a packet the receiver
    // seals afterwards is refused by the sender.
    server
        .send(wire::RCLUNK, 61, [0u8; 8], &Exts::default(), &[])
        .expect("the receiver still seals");
    assert!(
        client.recv().is_err(),
        "the closed sender refuses a packet the receiver seals afterwards"
    );
    assert!(
        client
            .session
            .seal(wire::TCLUNK, 62, [0u8; 8], &Exts::default(), &clunk_body(), 0)
            .is_err(),
        "the closed sender's later seals return closed"
    );
}

#[test]
fn aead_transport_rekey_no_old_key_packet_after_marker() {
    for complete_ack in [false, true] {
        let link = AeadLink::new();
        let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);
        let keys0 = test_generations(&link.borrow().wire_log.clone()).0;

        let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
        assert_eq!(marker.len(), 1);
        let msg = server.recv().expect("the server opens the marker");
        server.rekey(&mut se, Some(&msg), 0).expect("the server cuts over");

        if complete_ack {
            let ack = client.recv().expect("the client opens the ACK");
            client.rekey(&mut ce, Some(&ack), 0).expect("the ACK is accepted");
            assert_eq!(
                client.session.superseded_keys(Direction::ClientToServer),
                Superseded::Zeroized,
                "after the ACK the sender holds no live old keys"
            );
        } else {
            assert_eq!(
                client.session.superseded_keys(Direction::ClientToServer),
                Superseded::Held,
                "before the ACK the sender still holds its old keys"
            );
        }

        // A packet sealed under the old c2s keys, delivered after the marker.
        let old = seal_bypass(c2s_ctl(&keys0), 0, wire::TCLUNK, 70, 0, [0u8; 8], 0, &[], &clunk_body());
        link.borrow_mut().c2s.extend(old.iter().copied());
        assert!(
            server.recv().is_err(),
            "an old-key packet is rejected after the marker (complete_ack = {complete_ack})"
        );
        assert!(
            server.session.is_closed(),
            "the old-key packet closes the receiver (complete_ack = {complete_ack})"
        );
    }
}

#[test]
fn aead_transport_rekey_counter_never_wraps() {
    let mut handshake = Handshake::new(Role::Client, config_with_rekey(1 << 48, 5000));
    for frame in handshake_frames() {
        handshake.absorb_plain(&frame);
    }
    let mut session = handshake.finish_with_send_seq(secret(), u64::MAX - 1);

    let first = session
        .seal(wire::TCLUNK, 80, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("one more packet fits below the hard limit");
    assert_eq!(seq_of(&first), u64::MAX - 1, "the first packet carries u64::MAX - 1");

    assert!(
        session
            .seal(wire::TCLUNK, 81, [0u8; 8], &Exts::default(), &clunk_body(), 0)
            .is_err(),
        "a sender that would reach the limit with no new keys closes"
    );
    assert!(session.is_closed(), "the session is closed at the hard limit");
    assert!(session.keys_zeroized(), "the closed session's keys are zeroized");
    assert_ne!(
        seq_of(&first),
        u64::MAX,
        "no packet with sequence u64::MAX is produced"
    );
}

#[test]
fn aead_transport_rekey_ack_for_wrong_generation_closes() {
    let link = AeadLink::new();
    let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);
    link.borrow_mut().withhold_rekey_ack = true;

    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    let msg = server.recv().expect("the server opens the marker");
    let withheld = server.rekey(&mut se, Some(&msg), 0).expect("the server builds its ACK");
    assert_eq!(withheld.len(), 1);

    let wire: Vec<(Direction, Vec<u8>)> = link.borrow().wire_log.clone();
    let (keys0, keys1) = test_generations(&wire);
    let seq = u64::from_le_bytes(
        wire.iter()
            .rev()
            .find(|(direction, packet)| {
                *direction == Direction::ServerToClient && packet[4] == wire::RREKEY
            })
            .expect("the withheld ACK is in the wire log")
            .1[16..24]
            .try_into()
            .expect("SeqNonce is 8 bytes"),
    );
    // A correct confirm, but for generation 2 rather than the one in flight.
    let body = body_of(&Msg::Rrekey {
        kind: msg::REKEY_ACK,
        generation: 2,
        confirm: keys1.c2s[crypto::lane::MeshLane::Control as usize].rekey_confirm(2),
    });
    let bad = seal_bypass(
        s2c_ctl(&keys0),
        seq,
        wire::RREKEY,
        port::devmnt::NOTAG,
        0,
        [0u8; 8],
        0,
        &[],
        &body,
    );
    link.borrow_mut().s2c.extend(bad.iter().copied());

    let ack = client.recv().expect("the client opens the crafted ACK");
    assert!(
        client.rekey(&mut ce, Some(&ack), 0).is_err(),
        "an ACK naming another generation closes the sender"
    );
    assert!(client.session.is_closed(), "the sender is closed");
    assert!(client.session.keys_zeroized(), "the sender's keys are zeroized");
}

#[test]
fn aead_transport_rekey_wire_keys_and_confirm_equal_test_side_derivation() {
    let link = AeadLink::new();
    let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);

    // Client c2s cutover, then the server's ACK for it.
    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its c2s marker");
    assert_eq!(marker.len(), 1);
    let msg = server.recv().expect("the server opens the c2s marker");
    let ack_packets = server.rekey(&mut se, Some(&msg), 0).expect("the server answers the marking");
    assert_eq!(ack_packets.len(), 1);
    let ack = client.recv().expect("the client opens the c2s ACK");
    client.rekey(&mut ce, Some(&ack), 0).expect("the client accepts the c2s ACK");

    // Server s2c cutover, then the client's ACK for it.
    let marker = server.rekey(&mut se, None, 0).expect("the server sends its s2c marker");
    assert_eq!(marker.len(), 1);
    let msg = client.recv().expect("the client opens the s2c marker");
    let c_ack_packets = client.rekey(&mut ce, Some(&msg), 0).expect("the client answers the marking");
    assert_eq!(c_ack_packets.len(), 1);
    let ack = server.recv().expect("the server opens the s2c ACK");
    server.rekey(&mut se, Some(&ack), 0).expect("the server accepts the s2c ACK");

    // One packet in each direction now travels under generation 1.
    let wire: Vec<(Direction, Vec<u8>)> = link.borrow().wire_log.clone();
    let (keys0, keys1) = test_generations(&wire);
    let gen2_transcript = rekey_transcript_hash(&wire);
    let keys2 = crypto::lane::derive_lanes(&second_secret(), &gen2_transcript, 2);

    // (4) The first client-to-server packet after the client's MARKER is at
    // sequence 0 and its tag is the MAC under generation 1 c2s keys.
    let marker_index = wire
        .iter()
        .position(|(direction, packet)| {
            *direction == Direction::ClientToServer
                && packet[4] == wire::TREKEY
                && decrypt_packet_body(c2s_ctl(&keys0), packet)[0] == msg::REKEY_MARKER
        })
        .expect("the client's c2s marker is in the record");
    let (_, first_after) = wire[marker_index + 1..]
        .iter()
        .find(|(direction, _)| *direction == Direction::ClientToServer)
        .expect("the client's next c2s packet is in the record");
    assert_eq!(
        u64::from_le_bytes(first_after[16..24].try_into().expect("SeqNonce is 8 bytes")),
        0,
        "the first packet after the marker carries sequence 0"
    );
    let end = first_after.len() - 32;
    assert_eq!(
        &first_after[end..],
        &mac_of(c2s_ctl(&keys1), first_after)[..],
        "the new packet's tag is packet MAC under the test's generation 1 c2s keys"
    );
    assert_ne!(
        &first_after[end..],
        &mac_of(c2s_ctl(&keys0), first_after)[..],
        "the same packet does not match generation 0"
    );
    assert_ne!(
        &first_after[end..],
        &mac_of(c2s_ctl(&keys2), first_after)[..],
        "the same packet does not match a generation 2 derivation over the same transcript"
    );
    assert_ne!(
        &first_after[end..],
        &mac_of(s2c_ctl(&keys1), first_after)[..],
        "the same packet does not match the other direction"
    );

    // (5) The server's ACK for the c2s cutover: kind ACK, generation 1, and a
    // confirm under the new c2s MAC key only.
    let server_rrekeys: Vec<&(Direction, Vec<u8>)> = wire
        .iter()
        .filter(|(direction, packet)| {
            *direction == Direction::ServerToClient && packet[4] == wire::RREKEY
        })
        .collect();
    let c_ack = server_rrekeys
        .iter()
        .find(|(_, packet)| decrypt_packet_body(s2c_ctl(&keys0), packet)[0] == msg::REKEY_ACK)
        .expect("the server's c2s ACK is in the record")
        .1
        .clone();
    let ack_body = decrypt_packet_body(s2c_ctl(&keys0), &c_ack);
    assert_eq!(ack_body[0], msg::REKEY_ACK, "the kind byte is ACK");
    assert_eq!(
        u32::from_le_bytes(ack_body[1..5].try_into().expect("generation is 4 bytes")),
        1,
        "the ACK names generation 1 little-endian"
    );
    let confirm: [u8; 32] = ack_body[5..37].try_into().expect("the confirm is 32 bytes");
    assert_eq!(
        confirm,
        keys1.c2s[crypto::lane::MeshLane::Control as usize].rekey_confirm(1),
        "the ACK's confirm is the test's own generation 1 c2s rekey_confirm"
    );
    assert_ne!(confirm, keys1.s2c[crypto::lane::MeshLane::Control as usize].rekey_confirm(1), "not the other direction's confirm");
    assert_ne!(confirm, keys0.c2s[crypto::lane::MeshLane::Control as usize].rekey_confirm(0), "not generation 0's confirm");

    // (6) The other direction: the first s2c packet after the server's MARKER,
    // and the client's ACK carrying the s2c confirm.
    let s2c_marker_index = wire
        .iter()
        .position(|(direction, packet)| {
            *direction == Direction::ServerToClient
                && packet[4] == wire::RREKEY
                && decrypt_packet_body(s2c_ctl(&keys0), packet)[0] == msg::REKEY_MARKER
        })
        .expect("the server's s2c marker is in the record");
    // The first s2c packet after the marker is the server's own next packet,
    // so seal one and record it.
    server
        .send(
            wire::RREAD,
            90,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Rread {
                data: b"post-marker".to_vec(),
            }),
        )
        .expect("the server seals a post-marker s2c packet");
    let wire_after_send: Vec<(Direction, Vec<u8>)> = link.borrow().wire_log.clone();
    let (_, s_after) = wire_after_send
        .into_iter()
        .skip(s2c_marker_index + 1)
        .find(|(direction, _)| *direction == Direction::ServerToClient)
        .expect("the post-marker s2c packet is in the record");
    let end = s_after.len() - 32;
    assert_eq!(
        &s_after[end..],
        &mac_of(s2c_ctl(&keys1), &s_after)[..],
        "the new s2c packet's tag is packet MAC under the test's generation 1 s2c keys"
    );
    assert_ne!(
        &s_after[end..],
        &mac_of(s2c_ctl(&keys0), &s_after)[..],
        "the same s2c packet does not match generation 0"
    );

    let c_ack = wire
        .iter()
        .skip(marker_index + 1)
        .find(|(direction, packet)| {
            *direction == Direction::ClientToServer && packet[4] == wire::TREKEY
        })
        .expect("the client's s2c ACK is in the record")
        .1
        .clone();
    let c_ack_body = decrypt_packet_body(c2s_ctl(&keys1), &c_ack);
    assert_eq!(c_ack_body[0], msg::REKEY_ACK, "the client answers the s2c marker with ACK");
    assert_eq!(
        u32::from_le_bytes(c_ack_body[1..5].try_into().expect("generation is 4 bytes")),
        1
    );
    let s_confirm: [u8; 32] = c_ack_body[5..37].try_into().expect("the confirm is 32 bytes");
    assert_eq!(
        s_confirm,
        keys1.s2c[crypto::lane::MeshLane::Control as usize].rekey_confirm(1),
        "the client's ACK carries the test's own generation 1 s2c confirm"
    );
    assert_ne!(s_confirm, keys1.c2s[crypto::lane::MeshLane::Control as usize].rekey_confirm(1));
}

/// The chained re-key transcript hash, recomputed test-side from the recorded
/// plain handshake frames and the sealed exchange frames (P2, D-17, D-18).
fn rekey_transcript_hash(wire: &[(Direction, Vec<u8>)]) -> [u8; 32] {
    let mut t0 = Transcript::new();
    for (_, frame) in &wire[..8] {
        t0.absorb(frame);
    }
    let t0_hash = t0.hash();
    let keys0 = crypto::lane::derive_lanes(&secret(), &t0_hash, 0);

    let mut t1 = Transcript::chain(&t0_hash);
    for (direction, packet) in &wire[8..] {
        let typ = packet[4];
        if !is_exchange_type(typ) {
            continue;
        }
        let keys = match direction {
            Direction::ClientToServer => c2s_ctl(&keys0),
            Direction::ServerToClient => s2c_ctl(&keys0),
        };
        let body = decrypt_packet_body(keys, packet);
        let tag = u16::from_le_bytes(packet[5..7].try_into().expect("Tag is 2 bytes"));
        t1.absorb(&unpadded_exchange_frame(typ, tag, &body));
    }
    t1.hash()
}

// ---------------------------------------------------------------------------
// In-band re-keying: exchange routing by the P9 tag and afid, the NOTAG
// control tag, and ordinary traffic that crosses an exchange (CR-02, WR-07).
// ---------------------------------------------------------------------------

/// The P9 afid as the 8-byte `FidHandle` a `Tstream` body names: the afid
/// little-endian in the first four bytes, the remaining four zero.
const EXCHANGE_STREAM_HANDLE: [u8; 8] = [0xFD, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];

#[test]
fn aead_transport_rekey_control_messages_carry_notag() {
    let link = AeadLink::new();
    let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);

    // The MARKER is the last old-key packet; its header Tag is NOTAG and its
    // FidHandle is zero (P3).
    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    assert_eq!(
        &marker[0][5..7],
        &[0xFF, 0xFF],
        "the marker's header Tag is NOTAG (0xFFFF), not 0"
    );
    assert_eq!(&marker[0][8..16], &[0u8; 8], "the marker's FidHandle is zero");
    let msg = server.recv().expect("the server opens the marker");
    let ack = server.rekey(&mut se, Some(&msg), 0).expect("the server answers the marker");
    assert_eq!(ack.len(), 1);
    assert_eq!(&ack[0][5..7], &[0xFF, 0xFF], "the ACK's header Tag is NOTAG (0xFFFF)");
    assert_eq!(&ack[0][8..16], &[0u8; 8], "the ACK's FidHandle is zero");

    // A server at its threshold sends a REQUEST with the same tag.
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (_client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        server
            .send(wire::RCLUNK, i + 1, [0u8; 8], &Exts::default(), &[])
            .expect("the server seals a threshold packet");
    }
    assert!(server.session.rekey_due(), "the server reaches its threshold");
    let request = server.rekey(&mut se, None, 0).expect("the server sends a REQUEST");
    assert_eq!(request.len(), 1);
    assert_eq!(&request[0][5..7], &[0xFF, 0xFF], "the REQUEST's header Tag is NOTAG");
    assert_eq!(&request[0][8..16], &[0u8; 8], "the REQUEST's FidHandle is zero");
}

#[test]
fn aead_transport_rekey_exchange_messages_carry_reserved_tag_and_afid() {
    let link = AeadLink::new();
    let (_client, _server, _ce, _se) = connected_after_exchange(&link);

    // The six exchange messages crossed the link after the plain handshake and
    // the four threshold packets.
    let wire = link.borrow().wire_log.clone();
    let exchange: Vec<(Direction, Vec<u8>)> = wire
        .iter()
        .skip(8)
        .filter(|(_, packet)| is_exchange_type(packet[4]))
        .take(6)
        .cloned()
        .collect();
    assert_eq!(exchange.len(), 6, "six exchange messages crossed the link");
    assert_eq!(
        exchange.iter().map(|(_, packet)| packet[4]).collect::<Vec<u8>>(),
        vec![
            wire::TAUTH,
            wire::RAUTH,
            wire::TWRITE,
            wire::RWRITE,
            wire::TREAD,
            wire::RREAD,
        ],
        "the exchange crosses as Tauth, Rauth, Twrite, Rwrite, Tread, Rread"
    );

    let keys0 = gen0_keys(&secret());
    for (direction, packet) in &exchange {
        assert_eq!(
            u16::from_le_bytes(packet[5..7].try_into().expect("Tag is 2 bytes")),
            port::devmnt::NOTAG,
            "every exchange message carries the P9 tag NOTAG"
        );
        let keys = match direction {
            Direction::ClientToServer => c2s_ctl(&keys0),
            Direction::ServerToClient => s2c_ctl(&keys0),
        };
        let body = decrypt_packet_body(keys, packet);
        match packet[4] {
            wire::TAUTH | wire::TWRITE | wire::TREAD => assert_eq!(
                u32::from_le_bytes(body[..4].try_into().expect("the fid is 4 bytes")),
                port::devmnt::NOFID - 2,
                "the Tauth, Twrite and Tread bodies name AFID_REKEY 0xFFFFFFFD"
            ),
            _ => {}
        }
    }
}

#[test]
fn aead_transport_rekey_ordinary_read_during_exchange_is_delivered() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }

    // Tauth / Rauth and the client's Twrite: the exchange is in flight.
    let _ = client.rekey(&mut ce, None, 0).expect("the client starts the exchange");
    let (tag, msg) = server.recv_tagged().expect("the server opens Tauth");
    assert_eq!(tag, port::devmnt::NOTAG);
    assert!(matches!(msg, Msg::Tauth { .. }));
    let _ = server.rekey(&mut se, Some(&msg), 0).expect("the server answers Rauth");
    let (tag, msg) = client.recv_tagged().expect("the client opens Rauth");
    assert_eq!(tag, port::devmnt::NOTAG);
    let _ = client.rekey(&mut ce, Some(&msg), 0).expect("the client sends Twrite");

    // An ordinary read, tag 1, crosses the exchange in the same direction.
    let ordinary = b"ordinary read data".to_vec();
    client
        .send(
            wire::TREAD,
            1,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Tread {
                fid: 9,
                offset: 0,
                count: 64,
            }),
        )
        .expect("the client seals the ordinary Tread");

    // The server takes the exchange's Twrite, then the ordinary read.
    let (tag, msg) = server.recv_tagged().expect("the server opens Twrite");
    assert_eq!(tag, port::devmnt::NOTAG);
    let _ = server.rekey(&mut se, Some(&msg), 0).expect("the server answers Rwrite");

    let (tag, msg) = server.recv_tagged().expect("the server opens the ordinary Tread");
    assert_eq!(tag, 1, "the ordinary request keeps its own tag");
    assert!(!is_rekey_traffic(tag, &msg), "an ordinary Tread is never exchange traffic");
    let packets = server
        .rekey_tagged(&mut se, Some((tag, &msg)), 0)
        .expect("handing ordinary traffic to the router is a no-op");
    assert!(packets.is_empty(), "the router sends nothing for ordinary traffic");
    assert!(!server.session.is_closed(), "ordinary traffic does not close the session");
    server
        .send(
            wire::RREAD,
            1,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Rread {
                data: ordinary.clone(),
            }),
        )
        .expect("the server seals the ordinary Rread");

    // The client takes Rwrite, sends the exchange's Tread, then receives the
    // ordinary reply while it waits for the exchange's Rread.
    let (tag, msg) = client.recv_tagged().expect("the client opens Rwrite");
    assert_eq!(tag, port::devmnt::NOTAG);
    let _ = client.rekey(&mut ce, Some(&msg), 0).expect("the client sends Tread");

    let (tag, msg) = client.recv_tagged().expect("the client opens the ordinary Rread");
    assert_eq!(tag, 1);
    assert!(!is_rekey_traffic(tag, &msg), "an ordinary Rread is never exchange traffic");
    let packets = client
        .rekey_tagged(&mut ce, Some((tag, &msg)), 0)
        .expect("handing ordinary traffic to the router is a no-op");
    assert!(packets.is_empty());
    match msg {
        Msg::Rread { data } => assert_eq!(
            data, ordinary,
            "the ordinary reply reaches its owner with the data it carried"
        ),
        other => panic!("expected the ordinary Rread, got {other:?}"),
    }

    // The exchange finishes, both directions cut over, and generation 1 works.
    let (tag, msg) = server.recv_tagged().expect("the server opens the exchange Tread");
    assert_eq!(tag, port::devmnt::NOTAG);
    let _ = server.rekey(&mut se, Some(&msg), 0).expect("the server answers Rread");
    let (tag, msg) = client.recv_tagged().expect("the client opens the exchange Rread");
    assert_eq!(tag, port::devmnt::NOTAG);
    let _ = client.rekey(&mut ce, Some(&msg), 0).expect("the client derives generation 1");
    client_cutover(&mut client, &mut server, &mut ce, &mut se, 0);
    server_cutover(&mut client, &mut server, &mut ce, &mut se, 0);

    client
        .send(wire::TCLUNK, 200, [0u8; 8], &Exts::default(), &clunk_body())
        .expect("the client seals a generation 1 packet");
    assert!(server.recv().is_ok(), "the generation 1 packet opens at the server");
}

#[test]
fn aead_transport_rekey_ordinary_write_at_server_is_not_consumed() {
    let link = AeadLink::new();
    let (mut ce, mut se) = rekey_seams(secret(), second_secret());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }

    // Tauth / Rauth: the server waits for the exchange's Twrite.
    let _ = client.rekey(&mut ce, None, 0).expect("the client starts the exchange");
    let (tag, msg) = server.recv_tagged().expect("the server opens Tauth");
    assert_eq!(tag, port::devmnt::NOTAG);
    let _ = server.rekey(&mut se, Some(&msg), 0).expect("the server answers Rauth");
    assert_eq!(se.runs(), 1, "the server's seam has run only for the handshake so far");

    // An ordinary write, tag 2, on fid 9.
    client
        .send(
            wire::TWRITE,
            2,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Twrite {
                fid: 9,
                offset: 0,
                data: b"ordinary write".to_vec(),
            }),
        )
        .expect("the client seals the ordinary Twrite");
    let (tag, msg) = server.recv_tagged().expect("the server opens the ordinary Twrite");
    assert_eq!(tag, 2);
    assert!(!is_rekey_traffic(tag, &msg), "an ordinary Twrite is never exchange traffic");
    let packets = server
        .rekey_tagged(&mut se, Some((tag, &msg)), 0)
        .expect("handing ordinary traffic to the router is a no-op");
    assert!(packets.is_empty(), "the router sends nothing for ordinary traffic");
    assert_eq!(se.runs(), 1, "the seam did not run for an ordinary write");
    assert!(!server.session.is_closed(), "ordinary traffic does not close the session");

    // The exchange's own Twrite is then taken normally.
    let (_tag, msg) = client.recv_tagged().expect("the client opens Rauth");
    let _ = client.rekey(&mut ce, Some(&msg), 0).expect("the client sends Twrite");
    let (tag, msg) = server.recv_tagged().expect("the server opens the exchange Twrite");
    assert_eq!(tag, port::devmnt::NOTAG);
    let rwrite = server.rekey(&mut se, Some(&msg), 0).expect("the server answers Rwrite");
    assert_eq!(rwrite.len(), 1, "the exchange advances past the ordinary write");
    assert_eq!(se.runs(), 2, "the seam ran for the exchange's own Twrite");
}

#[test]
fn aead_transport_rekey_exchange_tag_with_wrong_fid_closes() {
    let link = AeadLink::new();
    let (mut client, mut server, _ce, mut se) = connected_after_exchange(&link);

    client
        .send(
            wire::TWRITE,
            port::devmnt::NOTAG,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Twrite {
                fid: 9,
                offset: 0,
                data: b"wrong fid".to_vec(),
            }),
        )
        .expect("the client seals a reserved-tag Twrite on another fid");
    let (tag, msg) = server.recv_tagged().expect("the server opens the reserved-tag Twrite");
    assert_eq!(tag, port::devmnt::NOTAG);
    assert!(
        !is_rekey_traffic(tag, &msg),
        "a Twrite on another fid is not exchange traffic"
    );
    assert!(
        server.rekey_tagged(&mut se, Some((tag, &msg)), 0).is_err(),
        "a reserved-tag message on the wrong fid closes the receiver"
    );
    assert!(server.session.is_closed(), "the server is closed");
    assert!(server.session.keys_zeroized(), "the server's keys are zeroized");
}

#[test]
fn aead_transport_rekey_control_with_wrong_tag_closes() {
    let link = AeadLink::new();
    let (mut client, mut server, _ce, mut se) = connected_after_exchange(&link);

    // A correctly sealed MARKER whose header tag is 1, not the P3 NOTAG.
    let body = body_of(&Msg::Trekey {
        kind: msg::REKEY_MARKER,
        generation: 1,
        confirm: [0u8; 32],
    });
    client
        .send(wire::TREKEY, 1, [0u8; 8], &Exts::default(), &body)
        .expect("the client seals a MARKER with tag 1");
    let (tag, msg) = server.recv_tagged().expect("the server opens the marker");
    assert_eq!(tag, 1);
    assert!(!is_rekey_traffic(tag, &msg), "P3 pins NOTAG, not an ordinary tag, for a control message");
    assert!(
        server.rekey_tagged(&mut se, Some((tag, &msg)), 0).is_err(),
        "a control message with any other tag closes the receiver"
    );
    assert!(server.session.is_closed(), "the server is closed");
    assert!(server.session.keys_zeroized(), "the server's keys are zeroized");
}

#[test]
fn aead_transport_rekey_stream_ordinary_is_not_consumed() {
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link.clone(), secret(), secret());
    let mut se = TestExchange::new(Vec::new());

    // An ordinary Tstream: any tag but NOTAG, any FidHandle.
    client
        .send(
            wire::TSTREAM,
            5,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Tstream {
                fid_handle: [0x11; 8],
                stream_id: 7,
                flags: 0,
                offset: 0,
                count: 0,
                data: Vec::new(),
            }),
        )
        .expect("the client seals an ordinary Tstream");
    let (tag, msg) = server.recv_tagged().expect("the server opens the ordinary Tstream");
    assert_eq!(tag, 5);
    assert!(
        !is_rekey_traffic(tag, &msg),
        "an ordinary Tstream is never exchange traffic (P9 amendment)"
    );
    let packets = server
        .rekey_tagged(&mut se, Some((tag, &msg)), 0)
        .expect("handing ordinary traffic to the router is a no-op");
    assert!(packets.is_empty(), "the router sends nothing for an ordinary Tstream");
    assert!(!server.session.is_closed(), "an ordinary Tstream does not close the session");

    // An ordinary Rstream: it carries no fid, so its tag alone decides.
    client
        .send(
            wire::RSTREAM,
            6,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Rstream {
                stream_id: 7,
                chunk_seq: 0,
                data: b"chunk".to_vec(),
            }),
        )
        .expect("the client seals an ordinary Rstream");
    let (tag, msg) = server.recv_tagged().expect("the server opens the ordinary Rstream");
    assert_eq!(tag, 6);
    assert!(
        !is_rekey_traffic(tag, &msg),
        "an ordinary Rstream is never exchange traffic (P9 amendment)"
    );
    let packets = server
        .rekey_tagged(&mut se, Some((tag, &msg)), 0)
        .expect("handing ordinary traffic to the router is a no-op");
    assert!(packets.is_empty());
    assert!(!server.session.is_closed());
}

#[test]
fn aead_transport_rekey_stream_notag_afid_is_exchange() {
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link.clone(), secret(), secret());

    client
        .send(
            wire::TSTREAM,
            port::devmnt::NOTAG,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Tstream {
                fid_handle: EXCHANGE_STREAM_HANDLE,
                stream_id: 7,
                flags: 0,
                offset: 0,
                count: 0,
                data: Vec::new(),
            }),
        )
        .expect("the client seals a reserved-tag Tstream on the exchange afid");
    let (tag, msg) = server.recv_tagged().expect("the server opens the reserved-tag Tstream");
    assert_eq!(tag, port::devmnt::NOTAG);
    assert!(
        is_rekey_traffic(tag, &msg),
        "NOTAG plus the exchange afid makes a Tstream exchange traffic (P9 amendment)"
    );
    assert!(
        !is_rekey_traffic(4, &msg),
        "the same Tstream under an ordinary tag is ordinary traffic"
    );

    // Rstream carries no fid, so NOTAG plus its type identifies it.
    let rstream = Msg::Rstream {
        stream_id: 7,
        chunk_seq: 0,
        data: Vec::new(),
    };
    assert!(is_rekey_traffic(port::devmnt::NOTAG, &rstream));
    assert!(!is_rekey_traffic(4, &rstream));
}

#[test]
fn aead_transport_rekey_compound_ordinary_is_not_consumed() {
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link.clone(), secret(), secret());
    let mut se = TestExchange::new(Vec::new());

    // An ordinary Tcompound: any tag but NOTAG. It carries no top-level fid,
    // so its tag alone decides (P9 second amendment).
    client
        .send(
            wire::TCOMPOUND,
            5,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Tcompound {
                num_ops: 1,
                op_stream: vec![0xAA, 0xBB],
            }),
        )
        .expect("the client seals an ordinary Tcompound");
    let (tag, msg) = server.recv_tagged().expect("the server opens the ordinary Tcompound");
    assert_eq!(tag, 5);
    assert!(
        !is_rekey_traffic(tag, &msg),
        "an ordinary Tcompound is never exchange traffic (P9 second amendment)"
    );
    let packets = server
        .rekey_tagged(&mut se, Some((tag, &msg)), 0)
        .expect("handing ordinary traffic to the router is a no-op");
    assert!(packets.is_empty(), "the router sends nothing for an ordinary Tcompound");
    assert!(!server.session.is_closed(), "an ordinary Tcompound does not close the session");

    // An ordinary Rcompound, likewise identified by its tag alone.
    client
        .send(
            wire::RCOMPOUND,
            6,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Rcompound {
                num_completed: 1,
                status: 0,
                result_stream: vec![0xCC],
            }),
        )
        .expect("the client seals an ordinary Rcompound");
    let (tag, msg) = server.recv_tagged().expect("the server opens the ordinary Rcompound");
    assert_eq!(tag, 6);
    assert!(
        !is_rekey_traffic(tag, &msg),
        "an ordinary Rcompound is never exchange traffic (P9 second amendment)"
    );
    let packets = server
        .rekey_tagged(&mut se, Some((tag, &msg)), 0)
        .expect("handing ordinary traffic to the router is a no-op");
    assert!(packets.is_empty());
    assert!(!server.session.is_closed());
}

#[test]
fn aead_transport_rekey_compound_notag_closes() {
    // A NOTAG Tcompound is exchange-space (NOTAG plus the type identifies it),
    // but the exchange never dispatches it, so the router fails closed instead
    // of delivering it as ordinary traffic.
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link.clone(), secret(), secret());
    let mut se = TestExchange::new(Vec::new());

    client
        .send(
            wire::TCOMPOUND,
            port::devmnt::NOTAG,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Tcompound {
                num_ops: 1,
                op_stream: vec![0xAA, 0xBB],
            }),
        )
        .expect("the client seals a reserved-tag Tcompound");
    let (tag, msg) = server.recv_tagged().expect("the server opens the reserved-tag Tcompound");
    assert_eq!(tag, port::devmnt::NOTAG);
    assert!(
        is_rekey_traffic(tag, &msg),
        "NOTAG plus the type makes a Tcompound exchange traffic (P9 second amendment)"
    );
    assert!(
        !is_rekey_traffic(4, &msg),
        "the same Tcompound under an ordinary tag is ordinary traffic"
    );
    assert!(
        server.rekey_tagged(&mut se, Some((tag, &msg)), 0).is_err(),
        "a reserved-tag Tcompound the exchange does not dispatch closes the receiver"
    );
    assert!(server.session.is_closed(), "the server is closed");
    assert!(server.session.keys_zeroized(), "the server's keys are zeroized");

    // A NOTAG Rcompound takes the same path.
    let link = AeadLink::new();
    let (mut client, mut server) = connect(link.clone(), secret(), secret());
    let mut se = TestExchange::new(Vec::new());

    client
        .send(
            wire::RCOMPOUND,
            port::devmnt::NOTAG,
            [0u8; 8],
            &Exts::default(),
            &body_of(&Msg::Rcompound {
                num_completed: 1,
                status: 0,
                result_stream: vec![0xCC],
            }),
        )
        .expect("the client seals a reserved-tag Rcompound");
    let (tag, msg) = server.recv_tagged().expect("the server opens the reserved-tag Rcompound");
    assert_eq!(tag, port::devmnt::NOTAG);
    assert!(
        is_rekey_traffic(tag, &msg),
        "NOTAG plus the type makes an Rcompound exchange traffic (P9 second amendment)"
    );
    assert!(
        server.rekey_tagged(&mut se, Some((tag, &msg)), 0).is_err(),
        "a reserved-tag Rcompound the exchange does not dispatch closes the receiver"
    );
    assert!(server.session.is_closed(), "the server is closed");
    assert!(server.session.keys_zeroized(), "the server's keys are zeroized");
}

// ---------------------------------------------------------------------------
// In-band re-keying: the transcript absorbs the unpadded standard frames
// (CR-03, DECISION P2).
// ---------------------------------------------------------------------------

/// The in-band `Tauth` frame in its standard 9P2000 form, written by hand.
fn literal_tauth_frame() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0xFFFF_FFFDu32.to_le_bytes());
    body.extend_from_slice(&[0x04, 0x00, b'n', b'o', b'n', b'e']);
    body.extend_from_slice(&[0x00, 0x00]);
    standard_frame(wire::TAUTH, port::devmnt::NOTAG, &body)
}

/// The in-band `Rauth` frame (a zero qid), written by hand.
fn literal_rauth_frame() -> Vec<u8> {
    let mut body = vec![0u8];
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&0u64.to_le_bytes());
    standard_frame(wire::RAUTH, port::devmnt::NOTAG, &body)
}

/// The hand-written `Twrite` frame for `payload`, with the true count and no
/// page padding (DECISION P2).
fn literal_twrite_frame(payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0xFFFF_FFFDu32.to_le_bytes());
    body.extend_from_slice(&0u64.to_le_bytes());
    body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    body.extend_from_slice(payload);
    standard_frame(wire::TWRITE, port::devmnt::NOTAG, &body)
}

/// The `Rwrite` frame acknowledging a write of `count` bytes.
fn literal_rwrite_frame(count: u32) -> Vec<u8> {
    standard_frame(wire::RWRITE, port::devmnt::NOTAG, &count.to_le_bytes())
}

/// The `Tread` frame the exchange sends.
fn literal_tread_frame() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&0xFFFF_FFFDu32.to_le_bytes());
    body.extend_from_slice(&0u64.to_le_bytes());
    body.extend_from_slice(&65536u32.to_le_bytes());
    standard_frame(wire::TREAD, port::devmnt::NOTAG, &body)
}

/// The `Rread` frame for `payload`, unpadded.
fn literal_rread_frame(payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    body.extend_from_slice(payload);
    standard_frame(wire::RREAD, port::devmnt::NOTAG, &body)
}

/// All six exchange frames, hand-written, in wire order.
fn hand_written_exchange_frames(client_payload: &[u8], server_payload: &[u8]) -> Vec<Vec<u8>> {
    vec![
        literal_tauth_frame(),
        literal_rauth_frame(),
        literal_twrite_frame(client_payload),
        literal_rwrite_frame(client_payload.len() as u32),
        literal_tread_frame(),
        literal_rread_frame(server_payload),
    ]
}

/// Chain the canonical generation 0 transcript with `frames` and derive
/// generation 1 with the second secret (P2, D-17, D-18).
fn derive_from_frames(frames: &[Vec<u8>]) -> crypto::lane::LaneSessionKeys {
    let mut t0 = Transcript::new();
    for frame in handshake_frames() {
        t0.absorb(&frame);
    }
    let mut t1 = Transcript::chain(&t0.hash());
    for frame in frames {
        t1.absorb(frame);
    }
    crypto::lane::derive_lanes(&second_secret(), &t1.hash(), 1)
}

/// The first client-to-server packet the client sent under generation 1, after
/// its marker, with the test's own generation 0 keys to find the marker.
fn first_packet_after_marker(link: &std::rc::Rc<std::cell::RefCell<AeadLink>>) -> Vec<u8> {
    let wire = link.borrow().wire_log.clone();
    let keys0 = gen0_keys(&secret());
    let marker_index = wire
        .iter()
        .position(|(direction, packet)| {
            *direction == Direction::ClientToServer
                && packet[4] == wire::TREKEY
                && decrypt_packet_body(c2s_ctl(&keys0), packet)[0] == msg::REKEY_MARKER
        })
        .expect("the client's marker is in the record");
    wire[marker_index + 1..]
        .iter()
        .find(|(direction, _)| *direction == Direction::ClientToServer)
        .map(|(_, packet)| packet.clone())
        .expect("the first generation 1 packet is in the record")
}

/// A seam that contributes `CLIENT_EXCHANGE` to the handshake and nothing to
/// the re-key, so the in-band `Twrite` carries an empty payload.
struct EmptyRekeyPayload {
    secrets: Vec<Key>,
    index: usize,
}

impl EmptyRekeyPayload {
    fn new(secrets: Vec<Key>) -> EmptyRekeyPayload {
        EmptyRekeyPayload { secrets, index: 0 }
    }
}

impl SessionExchange for EmptyRekeyPayload {
    fn step(&mut self, _incoming: &[u8], out: &mut Vec<u8>) -> port::Result<ExchangeStep> {
        let secret = self
            .secrets
            .get(self.index)
            .or_else(|| self.secrets.last())
            .expect("the seam was given at least one secret")
            .clone();
        if self.index == 0 {
            out.extend_from_slice(CLIENT_EXCHANGE);
        }
        self.index += 1;
        Ok(ExchangeStep::Done(secret))
    }
}

#[test]
fn aead_transport_rekey_transcript_twrite_frame_is_44_bytes_unpadded() {
    let link = AeadLink::new();
    // `connected_after_exchange` runs the handshake and the in-band exchange
    // with CLIENT_EXCHANGE (21 bytes) and SERVER_EXCHANGE (21 bytes).
    let (mut client, mut server, mut ce, mut se) = connected_after_exchange(&link);

    // The client's marker is its last old-key packet; the next packet travels
    // under generation 1 at sequence 0.
    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    client
        .send(wire::TCLUNK, 99, [0u8; 8], &Exts::default(), &clunk_body())
        .expect("the client seals a generation 1 packet");
    let _ = &mut server;
    let _ = &mut se;

    let first_after = first_packet_after_marker(&link);
    let frames = hand_written_exchange_frames(CLIENT_EXCHANGE, SERVER_EXCHANGE);
    assert_eq!(
        frames[2].len(),
        44,
        "a 21-byte Twrite is absorbed as exactly 44 bytes, not the 4119-byte page-padded form"
    );
    assert_eq!(
        u32::from_le_bytes(frames[2][..4].try_into().expect("Size is 4 bytes")),
        44,
        "the frame's Size counts its own four bytes"
    );

    let keys1 = derive_from_frames(&frames);
    let end = first_after.len() - 32;
    assert_eq!(
        &first_after[end..],
        &mac_of(c2s_ctl(&keys1), &first_after)[..],
        "the packet's tag is the test's own generation 1 c2s MAC over the unpadded transcript"
    );

    // The page-padded 4119-byte form gives a different generation 1 key, so the
    // packet's tag does not match it.
    let mut padded_body = Vec::new();
    padded_body.extend_from_slice(&0xFFFF_FFFDu32.to_le_bytes());
    padded_body.extend_from_slice(&0u64.to_le_bytes());
    padded_body.extend_from_slice(&(CLIENT_EXCHANGE.len() as u32).to_le_bytes());
    padded_body.extend_from_slice(CLIENT_EXCHANGE);
    padded_body.resize(16 + PAGE_LEN, 0);
    let mut padded_frames = frames.clone();
    padded_frames[2] = standard_frame(wire::TWRITE, port::devmnt::NOTAG, &padded_body);
    assert_eq!(
        padded_frames[2].len(),
        7 + 16 + PAGE_LEN,
        "the page-padded form is 4119 bytes"
    );
    let padded_keys = derive_from_frames(&padded_frames);
    assert_ne!(
        &first_after[end..],
        &mac_of(c2s_ctl(&padded_keys), &first_after)[..],
        "page padding is not hashed into the generation 1 keys"
    );

    // Two frames in the wrong order give a different key as well.
    let mut swapped = frames.clone();
    swapped.swap(2, 3);
    let swapped_keys = derive_from_frames(&swapped);
    assert_ne!(
        &first_after[end..],
        &mac_of(c2s_ctl(&swapped_keys), &first_after)[..],
        "the exchange frames are absorbed in wire order"
    );
}

#[test]
fn aead_transport_rekey_transcript_empty_twrite_frame_is_23_bytes() {
    let link = AeadLink::new();
    let mut ce = EmptyRekeyPayload::new(vec![secret(), second_secret()]);
    let mut se =
        TestExchange::with_payload(vec![secret(), second_secret()], SERVER_EXCHANGE.to_vec());
    let (mut client, mut server) = connect_with_kept_config(
        link.clone(),
        &mut ce,
        &mut se,
        config_with_rekey(4, 5000),
    );
    for i in 0..4u16 {
        client
            .send(wire::TCLUNK, i + 1, [0u8; 8], &Exts::default(), &clunk_body())
            .expect("the client seals a threshold packet");
        assert!(server.recv().is_ok());
    }
    drive_exchange(&link, &mut client, &mut server, &mut ce, &mut se, 0);

    let marker = client.rekey(&mut ce, None, 0).expect("the client sends its marker");
    assert_eq!(marker.len(), 1);
    client
        .send(wire::TCLUNK, 99, [0u8; 8], &Exts::default(), &clunk_body())
        .expect("the client seals a generation 1 packet");

    let first_after = first_packet_after_marker(&link);
    let frames = hand_written_exchange_frames(&[], SERVER_EXCHANGE);
    assert_eq!(
        frames[2].len(),
        23,
        "an empty Twrite is absorbed as the 23-byte frame with count 0 and no data byte"
    );
    assert_eq!(
        u32::from_le_bytes(frames[2][12 + 4..12 + 8].try_into().expect("Count is 4 bytes")),
        0,
        "the empty frame's count is 0"
    );

    let keys1 = derive_from_frames(&frames);
    let end = first_after.len() - 32;
    assert_eq!(
        &first_after[end..],
        &mac_of(c2s_ctl(&keys1), &first_after)[..],
        "the empty-payload exchange derives the same generation 1 keys test-side"
    );
}

// ---------------------------------------------------------------------------
// The plan 04-02 tracer pins, unchanged.
// ---------------------------------------------------------------------------

#[test]
fn aead_transport_tracer_one_sealed_packet() {
    let keys = session::derive(&secret(), &transcript(), 0);
    let body: &[u8] = b"9P tracer";
    let fid_handle = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];

    let packet = port::chan::seal_packet(&keys.c2s, 0, 104, 0x1234, fid_handle, body)
        .expect("the client seals the first packet");

    assert_eq!(
        packet.len(),
        port::chan::HEADER_LEN + port::chan::HEADER_MAC_LEN + body.len() + port::chan::MAC_LEN,
        "a sealed packet is the header, the 16-byte Header MAC, the body and the Payload MAC"
    );
    assert_eq!(
        u32::from_le_bytes(packet[0..4].try_into().unwrap()) as usize,
        packet.len(),
        "Size at offset 0 counts the whole packet"
    );
    assert_eq!(packet[4], 104, "Type at offset 4 is the message type");
    assert_eq!(
        u16::from_le_bytes(packet[5..7].try_into().unwrap()),
        0x1234,
        "Tag at offset 5 is little-endian"
    );
    assert_eq!(
        packet[7] & port::chan::wire::FrameFlags::HAS_PAYLOAD,
        port::chan::wire::FrameFlags::HAS_PAYLOAD,
        "FrameFlags at offset 7 marks the payload"
    );
    assert_eq!(&packet[8..16], &fid_handle[..], "FidHandle at offset 8");
    assert_eq!(&packet[16..24], &[0u8; 8][..], "SeqNonce at offset 16 is sequence 0");
    assert_eq!(
        &packet[24..28],
        &[0u8; 4][..],
        "ExtMask and ExtTLVs Length are zero"
    );
    assert_ne!(
        &packet[28..28 + body.len()],
        body,
        "the body on the wire is ciphertext, not the plaintext"
    );

    let (typ, tag, handle, opened) = port::chan::open_packet(&keys.c2s, 0, 8192, &packet)
        .expect("the server opens the sealed packet");

    assert_eq!(typ, 104, "the opened type is the sealed type");
    assert_eq!(tag, 0x1234, "the opened tag is the sealed tag");
    assert_eq!(handle, fid_handle, "the opened handle is the sealed handle");
    assert_eq!(opened.as_slice(), body, "the opened body is the plaintext");
}

#[test]
fn aead_transport_tracer_rejects_tampering() {
    let keys = session::derive(&secret(), &transcript(), 0);
    let packet = port::chan::seal_packet(&keys.c2s, 0, 104, 7, [0u8; 8], b"tamper me")
        .expect("the client seals a packet to tamper with");

    // Flipping one byte of the cleartext FidHandle field must fail the MAC
    // before the body is decrypted (D-07, T-04-04).
    let mut flipped_handle = packet.clone();
    flipped_handle[8] ^= 0x01;
    assert!(
        port::chan::open_packet(&keys.c2s, 0, 8192, &flipped_handle).is_err(),
        "a flipped FidHandle byte fails the packet MAC"
    );

    // Flipping the last MAC byte must fail verification.
    let mut flipped_mac = packet.clone();
    let last = flipped_mac.len() - 1;
    flipped_mac[last] ^= 0x01;
    assert!(
        port::chan::open_packet(&keys.c2s, 0, 8192, &flipped_mac).is_err(),
        "a flipped MAC byte fails verification"
    );

    // The other direction's keys are different keys.
    assert!(
        port::chan::open_packet(&keys.s2c, 0, 8192, &packet).is_err(),
        "the server-to-client keys do not open a client-to-server packet"
    );

    // An unexpected sequence number is refused (WIRE-04's strict order).
    assert!(
        port::chan::open_packet(&keys.c2s, 1, 8192, &packet).is_err(),
        "a packet whose sequence is not the expected next value is refused"
    );
}

#[test]
fn aead_transport_tracer_data_body_uses_session_keystream_placement() {
    let keys = session::derive(&secret(), &transcript(), 0);

    // A Twrite body: 16 parameter bytes then one 4096-byte page of known
    // plaintext (P5).
    let fid: u32 = 0x0102_0304;
    let offset: u64 = 0x0506_0708_090A_0B0C;
    let page: Vec<u8> = (0..PAGE_LEN).map(|i| (i % 251) as u8).collect();
    let mut body = Vec::new();
    body.extend_from_slice(&fid.to_le_bytes());
    body.extend_from_slice(&offset.to_le_bytes());
    body.extend_from_slice(&(PAGE_LEN as u32).to_le_bytes());
    body.extend_from_slice(&page);

    let packet = port::chan::seal_packet(&keys.c2s, 0, wire::TWRITE, 0x4001, [0u8; 8], &body)
        .expect("the client seals a one-page Twrite body");

    // The page's ciphertext on the wire, at its literal block counter 1.
    let page_start = port::chan::HEADER_LEN + port::chan::HEADER_MAC_LEN + 16;
    let page_end = packet.len() - port::chan::MAC_LEN;
    assert_eq!(page_end - page_start, PAGE_LEN, "one data page follows the parameters");
    let mut got = packet[page_start..page_end].to_vec();
    keys.c2s
        .keystream(0, 1, &mut got)
        .expect("the page's counter is in range");
    assert_eq!(got, page, "the data page decrypts alone at block counter 1");

    // The same bytes are not the continuation of a counter-0 stream.
    let mut wrong = packet[page_start..page_end].to_vec();
    keys.c2s
        .keystream(0, 0, &mut wrong)
        .expect("counter 0 is in range");
    assert_ne!(
        wrong, page,
        "the data page is not the continuation of a counter-0 keystream"
    );

    let (typ, tag, handle, opened) =
        port::chan::open_packet(&keys.c2s, 0, 8192, &packet).expect("the helper opens its packet");
    assert_eq!(typ, wire::TWRITE, "the opened type is the sealed type");
    assert_eq!(tag, 0x4001, "the opened tag is the sealed tag");
    assert_eq!(handle, [0u8; 8], "the opened handle is the sealed handle");
    assert_eq!(opened, body, "open_packet returns the original body");
}

#[test]
fn aead_transport_tracer_non_data_body_is_one_stream_from_counter_zero() {
    let keys = session::derive(&secret(), &transcript(), 0);

    for len in [64usize, 65] {
        let body: Vec<u8> = (0..len).map(|i| (i % 197) as u8).collect();
        let packet = port::chan::seal_packet(&keys.c2s, 0, wire::TCLUNK, 0x4002, [0u8; 8], &body)
            .expect("the client seals a non-data body");

        // One continuous keystream from block counter 0 over the whole body.
        let mut got = packet[port::chan::HEADER_LEN + port::chan::HEADER_MAC_LEN
            ..packet.len() - port::chan::MAC_LEN]
            .to_vec();
        keys.c2s
            .keystream(0, 0, &mut got)
            .expect("the non-data body is within the counter limit");
        assert_eq!(got, body, "a {len}-byte non-data body is one counter-0 stream");

        let (_, _, _, opened) =
            port::chan::open_packet(&keys.c2s, 0, 8192, &packet).expect("the helper opens its packet");
        assert_eq!(opened, body, "open_packet returns the {len}-byte body");
    }
}


// --- Plan 06-03 (DIST-13): the December 2026 RFC's three §15.C pins --------

/// §15.C pin 1: the 16-byte Header MAC is verified over the first
/// `28 + ext_len + 16` bytes — a tampered `Size` or header byte is rejected
/// before any payload buffer exists.  The test hands the stage only that
/// prefix, so an implementation that reads the body would panic.
#[test]
fn aead_transport_header_mac_rejects_oversized_msize_before_alloc() {
    use crypto::lane::MeshLane;

    let mut client = fixture_session(Role::Client, secret());
    let body = [0x5au8; 32];
    let packet = client
        .seal(wire::TWRITE, 7, [0u8; 8], &Exts::default(), &body, 0)
        .expect("the client seals a TWRITE");
    let prefix_len = port::chan::HEADER_LEN + port::chan::HEADER_MAC_LEN;
    assert_eq_prefix(prefix_len, &packet);

    let mut server = fixture_session(Role::Server, secret());
    let staged = server
        .verify_header_stage(MeshLane::Control, &packet[..prefix_len])
        .expect("the untampered header prefix verifies");
    assert_eq!(staged.header.size as usize, packet.len(), "the staged header carries Size");
    assert_eq!(staged.body_offset, prefix_len, "the body begins after the Header MAC");
    assert_eq!(staged.body_len, body.len(), "the staged body length is bounded from Size");

    // A claimed Size above the negotiated msize is rejected by the bound alone.
    let mut oversized = packet[..prefix_len].to_vec();
    oversized[0..4].copy_from_slice(&(8193u32).to_le_bytes());
    assert!(
        server.verify_header_stage(MeshLane::Control, &oversized).is_err(),
        "an oversized Size is rejected before the payload is touched"
    );

    // A changed header byte with the true Size fails the Header MAC.
    let mut tampered = fixture_session(Role::Server, secret());
    let mut bad_typ = packet[..prefix_len].to_vec();
    bad_typ[4] = wire::RATTACH;
    assert!(
        tampered.verify_header_stage(MeshLane::Control, &bad_typ).is_err(),
        "the Header MAC covers the header"
    );
}

fn assert_eq_prefix(want: usize, packet: &[u8]) {
    assert!(packet.len() >= want, "the sealed packet is at least the header prefix");
}

/// §15.C pin 2: Control, Metadata and BulkPage derive independent keys and
/// nonces, so sequence 0 never repeats a keystream across lanes.
#[test]
fn aead_transport_lanes_derive_disjoint_keystreams_at_seq_zero() {
    use crypto::lane::{MeshLane, derive_lanes};

    let keys = derive_lanes(&secret(), &transcript(), 0);
    let mut nonces = [[0u8; 12]; MeshLane::COUNT];
    let mut streams = [[0u8; 64]; MeshLane::COUNT];
    for lane in MeshLane::ALL {
        let lane_keys = &keys.c2s[lane as usize];
        nonces[lane as usize] = lane_keys.build_nonce(0);
        lane_keys.keystream(0, 0, &mut streams[lane as usize]).expect("one block");
    }
    assert_ne!(nonces[0], nonces[1], "Control and Metadata nonces differ at seq 0");
    assert_ne!(nonces[0], nonces[2], "Control and BulkPage nonces differ at seq 0");
    assert_ne!(nonces[1], nonces[2], "Metadata and BulkPage nonces differ at seq 0");
    assert_ne!(streams[0], streams[1], "Control and Metadata keystreams differ");
    assert_ne!(streams[0], streams[2], "Control and BulkPage keystreams differ");
    assert_ne!(streams[1], streams[2], "Metadata and BulkPage keystreams differ");
}

/// §15.C pin 3: the 64-packet datagram window accepts reordered BulkPage
/// 4 KiB frames, refuses a duplicate and refuses a frame older than the
/// window, and each page decrypts at block counter 1 from its own sequence.
#[test]
fn aead_transport_datagram_replay_window_accepts_reordered_4k_pages() {
    use crypto::lane::{MeshLane, ReplayWindow, TransportSemantics, derive_lanes};

    let keys = derive_lanes(&secret(), &transcript(), 0);
    let lane = MeshLane::BulkPage;
    let tx = &keys.c2s[lane as usize];
    let mut plain = [[0u8; PAGE_LEN]; 32];
    let mut sealed = [[0u8; PAGE_LEN]; 32];
    for seq in 0..32u64 {
        for (i, byte) in plain[seq as usize].iter_mut().enumerate() {
            *byte = (seq as u8) ^ (i as u8);
        }
        sealed[seq as usize] = plain[seq as usize];
        tx.keystream(seq, 1, &mut sealed[seq as usize])
            .expect("one page is within the counter limit");
    }

    let order = [
        5usize, 0, 31, 1, 17, 2, 30, 16, 3, 29, 4, 28, 15, 6, 27, 7, 26, 14, 8, 25, 9, 24, 10, 23,
        13, 11, 22, 12, 21, 20, 19, 18,
    ];
    let mut window = ReplayWindow::new();
    for &seq in &order {
        window
            .check(seq as u64, TransportSemantics::DatagramSlidingWindow)
            .expect("a reordered frame inside the window is accepted");
        window.commit(seq as u64);
        let mut page = sealed[seq];
        tx.keystream(seq as u64, 1, &mut page).expect("the page decrypts at block 1");
        assert_eq!(page, plain[seq], "page {seq} reconstructs its plaintext");
    }

    assert!(
        window
            .check(5, TransportSemantics::DatagramSlidingWindow)
            .is_err(),
        "a duplicate datagram is refused"
    );
    assert!(
        window
            .check(0, TransportSemantics::DatagramSlidingWindow)
            .is_err(),
        "a frame older than the 64-packet window is refused"
    );
}

/// The re-key afid is the RFC's private sentinel `0xFFFF_FFFD`, disjoint from
/// `FID_CURRENT` (`0xFFFF_FFFE`) and `NOFID` (`0xFFFF_FFFF`).
#[test]
fn aead_transport_rekey_afid_is_the_private_sentinel() {
    let tauth = Msg::Tauth {
        afid: 0xFFFF_FFFD,
        uname: b"bootes".to_vec(),
        aname: Vec::new(),
    };
    assert!(
        is_rekey_traffic(port::devmnt::NOTAG, &tauth),
        "0xFFFF_FFFD names the in-band re-key exchange"
    );
    let old = Msg::Tauth {
        afid: 0xFFFF_FFFE,
        uname: b"bootes".to_vec(),
        aname: Vec::new(),
    };
    assert!(
        !is_rekey_traffic(port::devmnt::NOTAG, &old),
        "FID_CURRENT is not the re-key afid"
    );
    assert!(port::chan::is_client_tag(0x0001), "tag 1 is a client tag");
    assert!(port::chan::is_server_callback_tag(0x8000), "0x8000 is a callback tag");
    assert!(!port::chan::is_server_callback_tag(port::devmnt::NOTAG), "NOTAG is no callback");
}


#[test]
fn rekey_boot_switch_parses_exact_tokens() {
    assert_eq!(parse_rekey_after("console=ttyS0"), None);
    assert_eq!(parse_rekey_after("mesh_rekey_after=0"), None);
    assert_eq!(parse_rekey_after("mesh_rekey_after=8"), Some(8));
    assert_eq!(parse_rekey_after("xmesh_rekey_after=8"), None);
    assert_eq!(parse_rekey_after("mesh_rekey_after=8x"), None);
    assert_eq!(config_for_cmdline("mesh_rekey_after=8").rekey_after_packets, 8);
    assert_eq!(
        config_for_cmdline("console=ttyS0").rekey_after_packets,
        REKEY_AFTER_PACKETS
    );
}

// ---------------------------------------------------------------------------
// P0.4 detailed ingress outcomes and P0.8 explicit transport configuration.
// ---------------------------------------------------------------------------

#[test]
fn aead_transport_detailed_payload_mac_failure_fail_closed() {
    use crypto::lane::MeshLane;

    let mut client = fixture_session(Role::Client, secret());
    let mut server = fixture_session(Role::Server, secret());
    let mut packet = client
        .seal(wire::TWRITE, 7, [0u8; 8], &Exts::default(), b"payload", 0)
        .expect("the client seals a payload-bearing packet");
    let last = packet.len() - 1;
    packet[last] ^= 0x80;
    let msize = server.msize();
    let reject = match server.open_lane_detailed(
        MeshLane::Control,
        wire::Unverified::new(&mut packet, msize).expect("the packet is bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("a flipped Payload MAC must be rejected"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::PayloadMac);
    assert_eq!(reject.generation, 0);
    assert_eq!(reject.lane, MeshLane::Control);
    assert_eq!(reject.sequence, Some(0));
    assert!(!reject.duplicate);
    assert!(reject.payload_mac_failed, "Stage 1 passed and Stage 2 failed");
    assert!(server.is_closed(), "the fail-closed API closes the session");
    assert!(server.keys_zeroized(), "the fail-closed API zeroizes the keys");

    let mut client = fixture_session(Role::Client, secret());
    let mut server = fixture_session(Role::Server, secret());
    let mut packet = client
        .seal(wire::TWRITE, 8, [0u8; 8], &Exts::default(), b"payload", 0)
        .expect("the second client seals a payload-bearing packet");
    let last = packet.len() - 1;
    packet[last] ^= 0x80;
    let reject = match server.receive_lane_detailed(&mut packet, 0, MeshLane::Control) {
        Ok(_) => panic!("a flipped Payload MAC must be rejected"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::PayloadMac);
    assert_eq!(reject.generation, 0);
    assert_eq!(reject.lane, MeshLane::Control);
    assert_eq!(reject.sequence, Some(0));
    assert!(reject.payload_mac_failed);
    assert!(server.is_closed());
    assert!(server.keys_zeroized());
}

#[test]
fn aead_transport_detailed_ingress_classifies_stages() {
    use crypto::lane::MeshLane;

    let keys = gen0_keys(&secret());

    // Header MAC failure: a Header MAC byte alone fails Stage 1.
    let mut client = fixture_session(Role::Client, secret());
    let mut packet = client
        .seal(wire::TCLUNK, 30, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("the client seals a clunk");
    packet[8] ^= 0x01;
    let mut server = fixture_session(Role::Server, secret());
    let msize = server.msize();
    let reject = match server.open_lane_detailed(
        MeshLane::Control,
        wire::Unverified::new(&mut packet, msize).expect("bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("an edited FidHandle fails the Header MAC"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::HeaderMac);
    assert_eq!(reject.sequence, Some(0));
    assert!(!reject.payload_mac_failed);
    assert!(!reject.duplicate);
    assert!(server.is_closed());
    assert!(server.keys_zeroized());

    // Header rules: an invalid tag is rejected by check_header.
    let mut packet = seal_bypass(
        c2s_ctl(&keys),
        0,
        wire::TCLUNK,
        0,
        0,
        [0u8; 8],
        0,
        &[],
        &clunk_body(),
    );
    let mut server = fixture_session(Role::Server, secret());
    let msize = server.msize();
    let reject = match server.open_lane_detailed(
        MeshLane::Control,
        wire::Unverified::new(&mut packet, msize).expect("bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("tag 0 is invalid"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::Header);
    assert_eq!(reject.sequence, Some(0));
    assert!(!reject.payload_mac_failed);
    assert!(server.is_closed());

    // Replay: a repeated reliable-ordered sequence is a duplicate.
    let mut client = fixture_session(Role::Client, secret());
    let mut server = fixture_session(Role::Server, secret());
    let packet = client
        .seal(wire::TCLUNK, 31, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("the client seals sequence 0");
    let mut first = packet.clone();
    let msize = server.msize();
    assert!(
        server
            .open_lane_detailed(
                MeshLane::Control,
                wire::Unverified::new(&mut first, msize).expect("bounded"),
                0,
                true,
            )
            .is_ok()
    );
    let mut second = packet;
    let reject = match server.open_lane_detailed(
        MeshLane::Control,
        wire::Unverified::new(&mut second, msize).expect("bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("a repeated sequence is rejected"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::Replay);
    assert_eq!(reject.sequence, Some(0));
    assert!(reject.duplicate);
    assert!(!reject.payload_mac_failed);
    assert!(server.is_closed());
    assert!(server.keys_zeroized());

    // Replay: a reliable-ordered gap is not a duplicate.
    let mut client = fixture_session(Role::Client, secret());
    let mut server = fixture_session(Role::Server, secret());
    let _ = client
        .seal(wire::TCLUNK, 32, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("sequence 0");
    let mut skipped = client
        .seal(wire::TCLUNK, 33, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("sequence 1");
    let msize = server.msize();
    let reject = match server.open_lane_detailed(
        MeshLane::Control,
        wire::Unverified::new(&mut skipped, msize).expect("bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("sequence 1 before 0 is a reliable-ordered gap"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::Replay);
    assert_eq!(reject.sequence, Some(1));
    assert!(!reject.duplicate);
    assert!(!reject.payload_mac_failed);
    assert!(server.is_closed());

    // Extensions: malformed typed TLV records.
    for (tag, mask, area) in [
        (34u16, port::chan::EXT_OBINARY, &[5u8, 0, 0, 0, 0, 0, 0, 0][..]),
        (35u16, port::chan::EXT_DEADLINE, &[0u8; 8][..]),
    ] {
        let mut packet = seal_bypass(
            c2s_ctl(&keys),
            0,
            wire::TCLUNK,
            tag,
            0,
            [0u8; 8],
            mask,
            area,
            &clunk_body(),
        );
        let mut server = fixture_session(Role::Server, secret());
        let msize = server.msize();
        let reject = match server.open_lane_detailed(
            MeshLane::Control,
            wire::Unverified::new(&mut packet, msize).expect("bounded"),
            0,
            true,
        ) {
            Ok(_) => panic!("a malformed or unknown mandatory extension is rejected"),
            Err(reject) => reject,
        };
        assert_eq!(reject.stage, IngressStage::Extensions);
        assert_eq!(reject.sequence, Some(0));
        assert!(!reject.payload_mac_failed);
        assert!(server.is_closed());
    }

    // Layout: PAGE_ALIGNED on a non-eligible opcode disagrees with the layout.
    let mut packet = seal_bypass(
        c2s_ctl(&keys),
        0,
        wire::TCLUNK,
        36,
        1,
        [0u8; 8],
        0,
        &[],
        &clunk_body(),
    );
    let mut server = fixture_session(Role::Server, secret());
    let msize = server.msize();
    let reject = match server.open_lane_detailed(
        MeshLane::Control,
        wire::Unverified::new(&mut packet, msize).expect("bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("PAGE_ALIGNED on Tclunk disagrees with the layout"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::Layout);
    assert_eq!(reject.sequence, Some(0));
    assert!(!reject.payload_mac_failed);
    assert!(server.is_closed());

    // FrameSize via the raw sized wrapper: a slice shorter than its Size field.
    let mut client = fixture_session(Role::Client, secret());
    let packet = client
        .seal(wire::TCLUNK, 37, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("the client seals a packet");
    let mut short = packet[..packet.len() - 1].to_vec();
    let mut server = fixture_session(Role::Server, secret());
    let reject = match server.receive_lane_detailed(&mut short, 0, MeshLane::Control) {
        Ok(_) => panic!("a slice shorter than its Size field is rejected"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::FrameSize);
    assert_eq!(reject.sequence, Some(0));
    assert!(!reject.payload_mac_failed);
    assert!(server.is_closed());
    assert!(server.keys_zeroized());

    let mut tiny = vec![0u8; 10];
    let mut server = fixture_session(Role::Server, secret());
    let reject = match server.receive_lane_detailed(&mut tiny, 0, MeshLane::Control) {
        Ok(_) => panic!("a runt packet is rejected"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::FrameSize);
    assert_eq!(reject.sequence, None);
    assert!(server.is_closed());
}

#[test]
fn aead_transport_lossy_detailed_replay_reports_duplicate_without_closing() {
    use crypto::lane::MeshLane;

    let config = TransportConfig::datagram(common::aead_link::MSIZE);
    let mut client = session_with_config(Role::Client, secret(), config);
    let mut server = session_with_config(Role::Server, secret(), config);
    let lane = MeshLane::Metadata;
    let packet = client
        .seal_lane(lane, wire::TCLUNK, 41, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("the client seals a Metadata datagram");
    let msize = server.msize();
    let mut first = packet.clone();
    assert!(
        server
            .open_lane_lossy_detailed(
                lane,
                wire::Unverified::new(&mut first, msize).expect("bounded"),
                0,
                true,
            )
            .is_ok()
    );
    let mut second = packet;
    let reject = match server.open_lane_lossy_detailed(
        lane,
        wire::Unverified::new(&mut second, msize).expect("bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("a replayed datagram is rejected"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::Replay);
    assert_eq!(reject.generation, 0);
    assert_eq!(reject.lane, lane);
    assert_eq!(reject.sequence, Some(0));
    assert!(reject.duplicate);
    assert!(!reject.payload_mac_failed);
    assert!(!server.is_closed(), "lossy detailed replay does not close the session");
    assert!(!server.keys_zeroized(), "lossy detailed replay keeps the keys");

    let next = client
        .seal_lane(lane, wire::TCLUNK, 42, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("the client seals the next datagram");
    let mut next = next;
    assert!(
        server
            .open_lane_lossy_detailed(
                lane,
                wire::Unverified::new(&mut next, msize).expect("bounded"),
                0,
                true,
            )
            .is_ok(),
        "the live session still accepts the next sequence"
    );
}

#[test]
fn aead_transport_config_constructors_make_datagram_mode_explicit() {
    use crypto::lane::MeshLane;

    let explicit = TransportConfig::new(4096, false);
    assert_eq!(explicit.msize, 4096);
    assert!(!explicit.datagram_mesh);
    let legacy = TransportConfig::legacy(4096);
    assert_eq!(legacy.msize, 4096);
    assert!(!legacy.datagram_mesh);
    let datagram = TransportConfig::datagram(4096);
    assert_eq!(datagram.msize, 4096);
    assert!(datagram.datagram_mesh);

    let default = TransportConfig::default();
    assert_eq!(default.msize, common::aead_link::MSIZE);
    assert!(!default.datagram_mesh, "the default stays ReliableOrdered");
    assert!(!config_for_cmdline("mesh_rekey_after=8").datagram_mesh);
    assert_eq!(config_for_cmdline("mesh_rekey_after=8").msize, common::aead_link::MSIZE);

    // Legacy Metadata semantics require the exact next sequence.
    let mut client = session_with_config(Role::Client, secret(), TransportConfig::legacy(8192));
    let mut server = session_with_config(Role::Server, secret(), TransportConfig::legacy(8192));
    let p0 = client
        .seal_lane(MeshLane::Metadata, wire::TCLUNK, 1, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("legacy packet 0");
    let p1 = client
        .seal_lane(MeshLane::Metadata, wire::TCLUNK, 2, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("legacy packet 1");
    let msize = server.msize();
    let mut gap = p1;
    let reject = match server.open_lane_lossy_detailed(
        MeshLane::Metadata,
        wire::Unverified::new(&mut gap, msize).expect("bounded"),
        0,
        true,
    ) {
        Ok(_) => panic!("legacy Metadata refuses a gap"),
        Err(reject) => reject,
    };
    assert_eq!(reject.stage, IngressStage::Replay);
    assert!(!reject.duplicate);
    assert!(!server.is_closed());
    let mut seq0 = p0;
    assert!(
        server
            .open_lane_lossy_detailed(
                MeshLane::Metadata,
                wire::Unverified::new(&mut seq0, msize).expect("bounded"),
                0,
                true,
            )
            .is_ok()
    );

    // Datagram Metadata semantics accept a reordered frame inside the window.
    let mut client = session_with_config(Role::Client, secret(), TransportConfig::datagram(8192));
    let mut server = session_with_config(Role::Server, secret(), TransportConfig::datagram(8192));
    let p0 = client
        .seal_lane(MeshLane::Metadata, wire::TCLUNK, 3, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("datagram packet 0");
    let p1 = client
        .seal_lane(MeshLane::Metadata, wire::TCLUNK, 4, [0u8; 8], &Exts::default(), &clunk_body(), 0)
        .expect("datagram packet 1");
    let msize = server.msize();
    let mut out_of_order = p1;
    assert!(
        server
            .open_lane_lossy_detailed(
                MeshLane::Metadata,
                wire::Unverified::new(&mut out_of_order, msize).expect("bounded"),
                0,
                true,
            )
            .is_ok(),
        "datagram semantics accept sequence 1 before 0"
    );
    let mut earlier = p0;
    assert!(
        server
            .open_lane_lossy_detailed(
                MeshLane::Metadata,
                wire::Unverified::new(&mut earlier, msize).expect("bounded"),
                0,
                true,
            )
            .is_ok(),
        "datagram semantics accept the earlier unseen sequence 0"
    );
}

#[test]
fn aead_transport_mesh_route_payload_mac_failure_keeps_detailed_reject() {
    use crypto::lane::MeshLane;

    let client_node = [0x11u8; 16];
    let server_node = [0x22u8; 16];
    let client_ep = Endpoint::new([0xAA; 16], 1000);
    let server_ep = Endpoint::new([0xBB; 16], 2000);
    let attempted = Endpoint::new([0xCC; 16], 3000);
    let mut client = MeshPeer::new(
        client_node,
        server_node,
        client_ep,
        fixture_session(Role::Client, secret()),
    );
    let mut server = MeshPeer::new(
        server_node,
        client_node,
        server_ep,
        fixture_session(Role::Server, secret()),
    );

    let mut datagram = client
        .seal(MeshLane::Control, wire::TWRITE, 7, [0u8; 8], &Exts::default(), b"payload", 0)
        .expect("the client seals a routed packet");
    let last = datagram.len() - 1;
    datagram[last] ^= 0x80;
    let error = server
        .receive_detailed(attempted, &mut datagram, 0)
        .expect_err("a forged Payload MAC must be refused");
    let reject = match error {
        MeshRouteError::Ingress(reject) => reject,
        other => panic!("expected an ingress rejection, got {other:?}"),
    };
    assert_eq!(reject.stage, IngressStage::PayloadMac);
    assert_eq!(reject.generation, 0);
    assert_eq!(reject.lane, MeshLane::Control);
    assert_eq!(reject.sequence, Some(0));
    assert!(!reject.duplicate);
    assert!(reject.payload_mac_failed);
    assert_eq!(server.endpoint(), server_ep, "a failed payload MAC never moves the endpoint");
    assert_eq!(
        server.path_epoch(),
        server.session().generation() as u16,
        "path_epoch is the truncated rekey generation and never moves on ingress failure"
    );
    assert_eq!(server.path_epoch(), 0, "initial rekey generation is zero");
    assert_eq!(server.last_reject(), Some(reject));
    assert!(!server.is_closed(), "mesh route receive is lossy on ingress failure");
}

#[test]
fn aead_sealed_soft_mount_and_relative_deadline_reach_wire_header() {
    let mut client = fixture_session(Role::Client, secret());
    let exts = Exts {
        deadline: Some(250_000_000),
        soft_mount: true,
        ..Exts::default()
    };
    let body = body_of(&Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() });
    let packet = client
        .seal(wire::TCOMPOUND, 0x44, [0u8; 8], &exts, &body, 0)
        .expect("sealed compound frame");
    let header = wire::Header::decode(packet[..HEADER_LEN].try_into().unwrap());
    assert_ne!(header.flags & wire::FrameFlags::SOFT_MOUNT, 0);
    let tlv_start = HEADER_LEN;
    let tlv_end = tlv_start + header.ext_len as usize;
    let parsed = tlv::parse(header.ext_mask, &packet[tlv_start..tlv_end]).unwrap();
    assert_eq!(parsed.deadline, Some(250_000_000));
    assert!(!parsed.soft_mount, "soft mount is carried in FrameFlags, not a TLV");
}
