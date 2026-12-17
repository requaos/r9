use r9_identity_transport::*;

fn request(total: u32, offset: u32, data: &[u8]) -> Vec<u8> {
    [b"part ".as_slice(), &total.to_le_bytes(), &offset.to_le_bytes(), data].concat()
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
    for (kind, minimum, maximum) in [
        (Kind::Msg1, 448, 131_744),
        (Kind::Msg2, 240, 65_744),
        (Kind::ClientDone, 80, 80),
        (Kind::ServerDone, 560, 197_360),
    ] {
        for size in [0, minimum - 1, maximum + 1, u32::MAX] {
            assert!(Framed::new(kind).push(0, &size.to_le_bytes()).is_err());
            assert!(Parts::new(Part::Request, kind).push(&request(size, 0, &[1])).is_err());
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
    for (kind, size, count) in [(Kind::Msg1, MAX_MSG1, 33), (Kind::Msg2, MAX_MSG2, 17)] {
        let body = Body::new(kind, vec![7; size]).unwrap();
        let mut buf = vec![0; MAX_RPC];
        let mut rx = Parts::new(Part::Reply, kind);
        for i in 0..count {
            let offset = i * 4000;
            let (n, sent) = Part::Reply.encode(&body, offset, &mut buf).unwrap();
            assert_eq!(sent, (size - offset).min(4000));
            assert_eq!(n, sent + 16);
            assert_eq!(&buf[..8], b"ok part ");
            assert_eq!(&buf[8..12], &(size as u32).to_le_bytes());
            assert_eq!(&buf[12..16], &(offset as u32).to_le_bytes());
            assert_eq!(rx.push(&buf[..n]).unwrap().as_deref(), (i == count - 1).then_some(&*body));
        }
    }
}

#[test]
fn done_requires_consistent_lengths_magic_and_token() {
    let mut done = vec![0; 560];
    done[80..88].copy_from_slice(b"R9GRANT2");
    done[88..92].copy_from_slice(&176u32.to_le_bytes());
    done[256..264].copy_from_slice(b"R9CRED02");
    done[264..268].copy_from_slice(&304u32.to_le_bytes());
    done[268] = 1;
    assert_eq!(server_done(&done).unwrap().credential.len(), 304);
    for i in [32, 80, 88, 93, 192, 256, 264, 268, 269] {
        done[i] ^= 1;
        assert!(Body::new(Kind::ServerDone, done.clone()).is_err());
        done[i] ^= 1;
    }
    done.push(0);
    assert!(server_done(&done).is_err());
    assert!(server_done(&done[..107]).is_err());
}
