use crypto::identity::{
    CertificateRef, Domain, Gid, IssuerId, KeyId, NodeId, Principal, Serial, Uid,
};

#[test]
fn decimal_ids_are_canonical_and_full_width() {
    for value in
        [1, 1 << 31, (1 << 32) - 1, 1 << 32, (1 << 32) + 1, (1 << 53) + 1, 1 << 63, u64::MAX]
    {
        let text = value.to_string();
        let uid: Uid = text.parse().unwrap();
        let serial: Serial = text.parse().unwrap();
        let gid: Gid = text.parse().unwrap();
        assert_eq!((uid.get(), serial.get(), gid.0), (value, value, value));
        assert_eq!(uid.to_string(), text);
        assert_eq!(serial.to_string(), text);
        assert_eq!(gid.to_string(), text);
    }
    assert_eq!("0".parse(), Ok(Gid(0)));
    assert!("0".parse::<Uid>().is_err());
    assert!("0".parse::<Serial>().is_err());
    assert!("0".parse::<KeyId>().is_err());
    assert_eq!("65535".parse::<KeyId>().unwrap().get(), u16::MAX);
    assert!("65536".parse::<KeyId>().is_err());
    for text in [
        "",
        "01",
        "00",
        "+1",
        "-2",
        " 1",
        "1\n",
        "0xff",
        "1.0",
        "1e4",
        "１",
        "18446744073709551616",
        "100000000000000000000",
    ] {
        assert!(text.parse::<Uid>().is_err());
        assert!(text.parse::<Serial>().is_err());
        assert!(text.parse::<Gid>().is_err());
    }
}

#[test]
fn binary_ids_are_exact_lowercase_bytes() {
    let text = "000102030405060708090a0b0c0d0eff";
    let bytes = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 255];
    assert_eq!(text.parse(), Ok(Domain(bytes)));
    assert_eq!(text.parse(), Ok(NodeId(bytes)));
    assert_eq!(text.parse::<IssuerId>().unwrap().as_bytes(), &bytes);
    assert_eq!(IssuerId::new(bytes).unwrap().to_string(), text);
    assert_eq!(NodeId(bytes).to_string(), text);
    assert_eq!(Domain(bytes).to_string(), text);
    assert!("0".repeat(32).parse::<IssuerId>().is_err());
    for invalid in
        [&text[1..], &format!("0{text}"), &text.to_uppercase(), &"é".repeat(16), &"g".repeat(32)]
    {
        assert!(invalid.parse::<Domain>().is_err());
        assert!(invalid.parse::<IssuerId>().is_err());
        assert!(invalid.parse::<NodeId>().is_err());
    }
}

#[test]
fn namespaces_keep_high_bits_and_principal_kinds_distinct() {
    let domain = Domain([1; 16]);
    let other = Domain([2; 16]);
    let uid = Uid::new(u64::MAX).unwrap();
    let user = Principal::User(domain, uid);
    assert_ne!(Principal::Anonymous, user);
    assert_ne!(Principal::Node(domain, NodeId([0xff; 16])), user);
    assert_ne!(Principal::User(other, uid), user);
    assert_ne!(Principal::User(domain, Uid::new(u32::MAX.into()).unwrap()), user);
    let reference = CertificateRef {
        domain,
        issuer_id: IssuerId::new([1; 16]).unwrap(),
        serial: Serial::new(42).unwrap(),
    };
    assert_ne!(reference, CertificateRef { domain: other, ..reference });
    assert_ne!(
        reference,
        CertificateRef { issuer_id: IssuerId::new([2; 16]).unwrap(), ..reference }
    );
    assert_ne!(
        reference,
        CertificateRef { serial: Serial::new((1 << 32) + 42).unwrap(), ..reference }
    );
}
