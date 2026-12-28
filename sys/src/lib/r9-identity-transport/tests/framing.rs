use r9_identity_transport::*;

const CANONICAL_GRANT_MAGIC: &[u8; 8] = b"R9GRANT\0";
const CANONICAL_CRED_MAGIC: &[u8; 8] = b"R9CRED\0\0";
const CANONICAL_DONE_LEN: usize = 80;

fn request(total: u32, offset: u32, data: &[u8]) -> Vec<u8> {
    [b"part ".as_slice(), &total.to_le_bytes(), &offset.to_le_bytes(), data].concat()
}

fn make_done(grant_len: usize, flags: u8, count: u8, cred_len: usize) -> Vec<u8> {
    let mut done = vec![0u8; CANONICAL_DONE_LEN + grant_len + cred_len];
    let token: [u8; 32] = core::array::from_fn(|i| (0x40 + i) as u8);
    done[32..64].copy_from_slice(&token);
    let grant = &mut done[CANONICAL_DONE_LEN..CANONICAL_DONE_LEN + grant_len];
    grant[..8].copy_from_slice(CANONICAL_GRANT_MAGIC);
    grant[8..12].copy_from_slice(&(grant_len as u32).to_le_bytes());
    grant[12] = flags;
    grant[14..16].copy_from_slice(&6u16.to_le_bytes());
    grant[112..144].copy_from_slice(&token);
    let credential = &mut done[CANONICAL_DONE_LEN + grant_len..];
    credential[..8].copy_from_slice(CANONICAL_CRED_MAGIC);
    credential[8..12].copy_from_slice(&(cred_len as u32).to_le_bytes());
    credential[12] = count;
    done
}

fn minimal_done() -> Vec<u8> {
    make_done(MIN_GRANT, 1, 1, MIN_CRED)
}

#[test]
fn parts_are_exact_ordered_single_use_and_fail_closed() {
    let first = request(448, 0, &[0; 4]);
    let last = request(448, 4, &[0; 444]);
    for bad in [
        first.clone(),
        request(448, 3, &[1]),
        request(448, 5, &[1]),
        request(449, 4, &[1]),
        request(448, 4, &[]),
        request(448, 4, &[1; 445]),
        request(448, u32::MAX, &[1]),
        b"ok part ".to_vec(),
        b"write obsolete".to_vec(),
    ] {
        let mut rx = Parts::new(Part::Request, Kind::Msg1);
        assert!(rx.push(&first).unwrap().is_none());
        assert!(rx.push(&bad).is_err());
        assert!(rx.push(&last).is_err());
    }
    let mut rx = Parts::new(Part::Request, Kind::Msg1);
    assert!(rx.push(&first).unwrap().is_none());
    assert_eq!(&*rx.push(&last).unwrap().unwrap(), &[0; 448]);
    assert!(rx.push(&first).is_err());
    let mut rx = Parts::new(Part::Request, Kind::Msg1);
    assert!(rx.push(&request(8000, 0, &[0; 4001])).is_err());
}

#[test]
fn bound_first_length_word_and_abort_on_bad_offsets() {
    assert_eq!(
        (
            MIN_MSG1,
            MAX_MSG1,
            MIN_MSG2,
            MAX_MSG2,
            MIN_SERVER_DONE,
            MAX_SERVER_DONE,
            MIN_GRANT,
            MAX_GRANT,
            MIN_CRED,
            MAX_CRED,
            MAX_PART,
            MAX_RPC,
        ),
        (448, 131_744, 240, 65_744, 560, 197_360, 176, 65_680, 304, 131_600, 4000, 4096)
    );
    for (kind, minimum, maximum) in [
        (Kind::Msg1, 448, 131_744),
        (Kind::Msg2, 240, 65_744),
        (Kind::ClientDone, 80, 80),
        (Kind::ServerDone, 560, 197_360),
    ] {
        assert!(kind.check(minimum).is_ok());
        assert!(kind.check(maximum).is_ok());
        for size in [0usize, minimum - 1, maximum + 1, u32::MAX as usize] {
            let total = u32::try_from(size).unwrap();
            assert!(Framed::new(kind).push(0, &total.to_le_bytes()).is_err());
            assert!(Parts::new(Part::Request, kind).push(&request(total, 0, &[1])).is_err());
        }
    }
    for (offset, data) in [(0, &[1][..]), (3, &[1]), (2, &[]), (2, &[0; 451])] {
        let mut rx = Framed::new(Kind::Msg1);
        assert!(rx.push(0, &448u32.to_le_bytes()[..2]).unwrap().is_none());
        assert!(rx.push(offset, data).is_err());
        assert!(rx.push(2, &[0; 450]).is_err());
    }
}

#[test]
fn split_header_and_every_fragment_at_one_byte() {
    let body = vec![0; 240];
    let wire = [&240u32.to_le_bytes()[..], &body].concat();
    let mut rx = Framed::new(Kind::Msg2);
    for (i, byte) in wire.iter().enumerate() {
        let chunk = fragment(Kind::Msg2, &body, i, 1).unwrap();
        assert_eq!(chunk, [*byte]);
        let message = rx.push(i, &chunk).unwrap();
        assert_eq!(message.as_deref(), (i == 243).then_some(body.as_slice()));
    }
    assert!(rx.push(244, &[1]).is_err());
}

#[test]
fn exact_rpc_budgets_and_wire_headers() {
    let cases = [
        (Kind::Msg1, Body::new(Kind::Msg1, vec![7; MAX_MSG1]).unwrap(), 33usize),
        (Kind::Msg2, Body::new(Kind::Msg2, vec![7; MAX_MSG2]).unwrap(), 17),
        (Kind::ClientDone, Body::new(Kind::ClientDone, vec![7; 80]).unwrap(), 1),
        (
            Kind::ServerDone,
            Body::new(Kind::ServerDone, make_done(MAX_GRANT, 3, 2, MAX_CRED)).unwrap(),
            50,
        ),
    ];
    for (kind, body, count) in cases {
        let size = body.len();
        assert_eq!(size.div_ceil(MAX_PART), count);
        let mut buf = vec![0; MAX_RPC];

        let mut rx = Parts::new(Part::Reply, kind);
        for i in 0..count {
            let offset = i * MAX_PART;
            let (n, sent) = Part::Reply.encode(&body, offset, &mut buf).unwrap();
            assert_eq!(sent, (size - offset).min(MAX_PART));
            assert_eq!(n, sent + 16);
            assert_eq!(&buf[..8], b"ok part ");
            assert_eq!(&buf[8..12], &(size as u32).to_le_bytes());
            assert_eq!(&buf[12..16], &(offset as u32).to_le_bytes());
            assert_eq!(rx.push(&buf[..n]).unwrap().as_deref(), (i == count - 1).then_some(&*body));
        }

        let mut rx = Parts::new(Part::Request, kind);
        for i in 0..count {
            let offset = i * MAX_PART;
            let (n, sent) = Part::Request.encode(&body, offset, &mut buf).unwrap();
            assert_eq!(sent, (size - offset).min(MAX_PART));
            assert_eq!(n, sent + 13);
            assert_eq!(&buf[..5], b"part ");
            assert_eq!(&buf[5..9], &(size as u32).to_le_bytes());
            assert_eq!(&buf[9..13], &(offset as u32).to_le_bytes());
            assert_eq!(rx.push(&buf[..n]).unwrap().as_deref(), (i == count - 1).then_some(&*body));
        }
    }
}

#[test]
fn done_requires_consistent_lengths_magic_and_token() {
    let mut done = minimal_done();
    assert_eq!(done.len(), MIN_SERVER_DONE);
    let parsed = server_done(&done).unwrap();
    assert_eq!((parsed.grant.len(), parsed.credential.len()), (176, 304));
    assert_eq!(&parsed.grant[..8], CANONICAL_GRANT_MAGIC);
    assert_eq!(&parsed.credential[..8], CANONICAL_CRED_MAGIC);
    assert!(Body::new(Kind::ServerDone, done.clone()).is_ok());

    for i in [32, 80, 88, 92, 93, 192, 256, 264, 268, 269] {
        done[i] ^= 1;
        assert!(server_done(&done).is_err(), "byte {i}");
        assert!(Body::new(Kind::ServerDone, done.clone()).is_err(), "byte {i}");
        done[i] ^= 1;
    }
    done.push(0);
    assert!(server_done(&done).is_err());
    assert!(server_done(&done[..107]).is_err());
}

#[test]
fn done_enforces_canonical_headers_epoch_flags_and_bounds() {
    let mut done = minimal_done();
    done[94..96].copy_from_slice(&[0, 0]);
    assert!(server_done(&done).is_err());
    assert!(Body::new(Kind::ServerDone, done).is_err());

    for bad_flags in [0u8, 2, 4, 0x80] {
        let mut done = minimal_done();
        done[92] = bad_flags;
        assert!(server_done(&done).is_err(), "flags {bad_flags}");
    }
    for flags in [1u8, 3] {
        let mut done = minimal_done();
        done[92] = flags;
        assert!(server_done(&done).is_ok(), "flags {flags}");
    }

    let mut done = minimal_done();
    done[93] = 1;
    assert!(server_done(&done).is_err());
    for byte in 269..272 {
        let mut done = minimal_done();
        done[byte] = 1;
        assert!(server_done(&done).is_err(), "credential reserved {byte}");
    }

    assert!(server_done(&make_done(175, 1, 1, 305)).is_err());
    assert!(server_done(&make_done(MAX_GRANT + 1, 1, 1, MIN_CRED)).is_err());
    assert!(server_done(&make_done(176, 1, 0, 304)).is_err());
    assert!(server_done(&make_done(176, 1, 3, 592)).is_err());
    assert!(server_done(&make_done(177, 1, 1, 303)).is_err());
    assert!(server_done(&make_done(176, 1, 1, 65_809)).is_err());
    assert!(server_done(&make_done(176, 1, 2, 591)).is_err());
    assert!(server_done(&make_done(176, 1, 2, 131_601)).is_err());
    assert!(server_done(&make_done(176, 1, 1, 304)).is_ok());
    assert!(server_done(&make_done(176, 1, 1, 65_808)).is_ok());
    assert!(server_done(&make_done(176, 1, 2, 592)).is_ok());
    assert!(server_done(&make_done(176, 1, 2, 131_600)).is_ok());
    assert!(server_done(&make_done(MAX_GRANT, 1, 1, MIN_CRED)).is_ok());

    let max = make_done(MAX_GRANT, 3, 2, MAX_CRED);
    assert_eq!(max.len(), MAX_SERVER_DONE);
    let parsed = server_done(&max).unwrap();
    assert_eq!((parsed.grant.len(), parsed.credential.len()), (MAX_GRANT, MAX_CRED));
    assert!(Body::new(Kind::ServerDone, max).is_ok());

    let delegated_min = make_done(MIN_GRANT, 3, 2, 592);
    assert_eq!(delegated_min.len(), 848);
    assert!(Body::new(Kind::ServerDone, delegated_min).is_ok());
}

#[test]
fn done_rejects_legacy_magics_and_mismatched_headers() {
    const OLD_MAGICS: [&[u8; 8]; 7] =
        [b"R9GRANT2", b"R9CRED02", b"R9IDSET1", b"R9ENROL2", b"R9LOGIN3", b"R9CRL002", b"R9RBAC01"];
    for old in OLD_MAGICS {
        assert_ne!(old, CANONICAL_GRANT_MAGIC);
        assert_ne!(old, CANONICAL_CRED_MAGIC);
        let mut done = minimal_done();
        done[80..88].copy_from_slice(old);
        assert!(server_done(&done).is_err());
        assert!(Body::new(Kind::ServerDone, done).is_err());

        let mut done = minimal_done();
        done[256..264].copy_from_slice(old);
        assert!(server_done(&done).is_err());
        assert!(Body::new(Kind::ServerDone, done).is_err());
    }

    for bad in [0u32, 175, 177, MAX_GRANT as u32 + 1] {
        let mut done = minimal_done();
        done[88..92].copy_from_slice(&bad.to_le_bytes());
        assert!(server_done(&done).is_err(), "grant total {bad}");
    }
    for bad in [0u32, 303, 305, MAX_CRED as u32 + 1] {
        let mut done = minimal_done();
        done[264..268].copy_from_slice(&bad.to_le_bytes());
        assert!(server_done(&done).is_err(), "credential total {bad}");
    }
    let mut done = minimal_done();
    done[80] ^= 1;
    assert!(server_done(&done).is_err());
    let mut done = minimal_done();
    done[256] ^= 1;
    assert!(server_done(&done).is_err());
    for i in 0..8 {
        let mut done = minimal_done();
        done[80 + i] ^= 0x80;
        assert!(server_done(&done).is_err(), "grant magic byte {i}");
        let mut done = minimal_done();
        done[256 + i] ^= 0x80;
        assert!(server_done(&done).is_err(), "credential magic byte {i}");
    }
}
