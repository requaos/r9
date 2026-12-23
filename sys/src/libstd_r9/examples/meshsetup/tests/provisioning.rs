mod common;

use std::fs;
use std::path::Path;

use common::{
    FactotumCtl, FakeCpusrv, FixedRandom, PanicRandom, TempRoot, hex, mode, parse_hex32_file,
    snapshot_tree,
};
use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, InlineAuthorityDir, MeshCert, SignedCrlHeader,
    hash_auth_domain,
};
use crypto::crl::decode_crl;
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use crypto::userdir::verify_signed;
use meshsetup::{
    CPU_ACCESS_GROUP, CreateParams, Ctl, DEFAULT_USER_GROUPS, InviteParams, JoinParams, activate,
    create_domain, invite_client, join_domain, parse_offline_invite, show, verify,
};
use r9term_proto::qr_enroll::{QrEnrollmentInvite, parse_qr_uri, verify_offline_invite};

fn hex_decode(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn attr<'a>(line: &'a str, name: &str) -> &'a str {
    let prefix = format!("{name}=");
    line.split_whitespace()
        .find_map(|word| word.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("missing {name} in {line}"))
}

fn params() -> CreateParams {
    CreateParams {
        domain: "glenda.r9".to_string(),
        endpoint: "10.0.0.24".to_string(),
        port: 17010,
        nic: Some("ether1".to_string()),
        first_user: "glenda".to_string(),
        first_uid: 1000,
        first_groups: DEFAULT_USER_GROUPS,
        first_password: b"correct horse".to_vec(),
        kid: 1,
        epoch: 1,
    }
}

fn create(root: &Path) -> meshsetup::CreateReport {
    let mut random = FixedRandom::new(0x1234_5678_9abc_def0);
    create_domain(root, &params(), &mut random, 1_800_000_000).unwrap()
}

fn state_dir(root: &Path) -> std::path::PathBuf {
    root.join("adm/mesh/glenda.r9")
}

fn authority_dir(ca_pub: [u8; 32]) -> InlineAuthorityDir {
    InlineAuthorityDir { root_kid: 1, root_ed25519_pub: ca_pub, delegated: None }
}

fn decode_crl_for(root: &Path) -> (crypto::cert::RoaringCrl, SignedCrlHeader) {
    let ca_pub = parse_hex32_file(&state_dir(root).join("ca.pub"));
    let raw = fs::read(state_dir(root).join("revoked.roar")).unwrap();
    decode_crl(&raw, "glenda.r9", &authority_dir(ca_pub), 0, 0).unwrap()
}

fn vault_text(root: &Path, user: &str, password: &[u8]) -> String {
    let raw = fs::read(root.join(format!("usr/{user}/lib/mesh.vault"))).unwrap();
    let plain = factotum::vault::open(password, &raw).unwrap();
    String::from_utf8(plain.bytes().to_vec()).unwrap()
}

#[test]
fn create_is_idempotent_with_secret_modes_and_verifiable_identities() {
    let tmp = TempRoot::new("create");
    let root = tmp.path();
    let report = create(root);
    meshsetup::project_runtime(root, None).unwrap();
    assert!(report.created);
    assert_eq!(report.domain, "glenda.r9");
    assert_eq!(report.first_user, "glenda");
    assert_eq!(report.first_uid, 1000);
    assert_ne!(report.first_uid, r9_rbac::ANON_UID);

    let dir = state_dir(root);
    assert_eq!(mode(&dir), 0o700);
    for secret in ["ca.key", "dom.psk", "server.x25519", "server.ed25519"] {
        assert_eq!(mode(&dir.join(secret)), 0o600, "{secret}");
    }
    for public in ["ca.pub", "users", "users.sig", "revoked.roar", "state"] {
        assert_eq!(mode(&dir.join(public)), 0o644, "{public}");
    }
    let vault = root.join("usr/glenda/lib/mesh.vault");
    assert_eq!(mode(&vault), 0o600);
    assert_eq!(mode(&root.join("adm/mesh/login.keys")), 0o644);

    let first_node = report.first_node.clone().expect("first user node");
    assert_eq!(mode(&dir.join("peers").join(format!("{first_node}.cert"))), 0o644);
    assert_eq!(mode(&dir.join("peers").join(format!("{}.cert", report.server_node))), 0o644);

    let ca_seed_bytes = parse_hex32_file(&dir.join("ca.key"));
    let ca_pub = parse_hex32_file(&dir.join("ca.pub"));
    assert_eq!(DalekEd25519.pubkey_from_seed(&ca_seed_bytes), ca_pub);
    let psk = parse_hex32_file(&dir.join("dom.psk"));
    let server_seed = parse_hex32_file(&dir.join("server.x25519"));
    let server_sign = parse_hex32_file(&dir.join("server.ed25519"));
    assert_ne!(server_seed, server_sign);
    let server_pub = X25519.pubkey_from_secret(&server_seed);
    assert_eq!(report.server_public_key, hex(&server_pub));
    assert_eq!(report.server_node, hex(&node_id_from_pubkey(&server_pub)));

    let (crl, header) = decode_crl_for(root);
    assert!(crl.serials.is_empty() && crl.uids.is_empty());
    assert_eq!(header.crl_seq(), 1);
    assert_eq!(header.current_epoch(), 1);
    let epoch = header.current_epoch();

    let server_cert = MeshCert::from_bytes(
        &fs::read(dir.join("peers").join(format!("{}.cert", report.server_node))).unwrap(),
    )
    .unwrap();
    assert_eq!(server_cert.cert_flags, CertFlags::NODE);
    assert_eq!(server_cert.static_x25519_pub, server_pub);
    server_cert
        .verify_chain(
            &DalekEd25519,
            &crl,
            &authority_dir(ca_pub),
            &hash_auth_domain("glenda.r9"),
            CertFlags::NODE,
            epoch,
            Some(&server_pub),
        )
        .expect("server cert verifies");

    let users_body = fs::read(dir.join("users")).unwrap();
    let users_sig = fs::read(dir.join("users.sig")).unwrap();
    let verified = verify_signed(&DalekEd25519, &users_sig, &users_body, "glenda.r9", 0, |kid| {
        (kid == 1).then_some(ca_pub)
    })
    .expect("users verify");
    assert_eq!(verified.seq, 1);
    assert_eq!(verified.directory.name_of(1000), Some("glenda"));
    let names = verified.directory.group_names(DEFAULT_USER_GROUPS);
    assert!(names.contains(&"cpu_access"), "{names:?}");
    assert!(names.contains(&"compute"), "{names:?}");

    let text = vault_text(root, "glenda", b"correct horse");
    assert!(text.starts_with("key proto=mesh_id role=client dom=glenda.r9 "));
    let user_seed_hex = attr(&text, "!priv");
    let user_seed: [u8; 32] = hex_decode(user_seed_hex).try_into().unwrap();
    let user_pub = X25519.pubkey_from_secret(&user_seed);
    assert_ne!(user_seed, server_seed);
    let user_cert = MeshCert::from_bytes(&hex_decode(attr(&text, "cert"))).unwrap();
    assert_eq!(user_cert.principal_uid(), 1000);
    assert_eq!(user_cert.groups_mask(), report.first_groups);
    assert_ne!(user_cert.groups_mask() & CPU_ACCESS_GROUP, 0);
    assert_eq!(user_cert.static_x25519_pub, user_pub);
    assert_eq!(user_cert.cert_flags, CertFlags::NODE | CertFlags::USER);
    user_cert
        .verify_chain(
            &DalekEd25519,
            &crl,
            &authority_dir(ca_pub),
            &hash_auth_domain("glenda.r9"),
            CertFlags::NODE | CertFlags::USER,
            epoch,
            Some(&user_pub),
        )
        .expect("first user cert verifies");

    // No temp files and no secrets in show/state/public files.
    let tree = snapshot_tree(root);
    assert!(!tree.keys().any(|name| name.contains(".tmp.")), "{:?}", tree.keys());
    let why = show(root, None).unwrap().render();
    assert!(why.contains("domain=glenda.r9"));
    assert!(why.contains(&report.server_public_key));
    assert!(why.contains("next-step="));
    let secrets = [
        hex(&ca_seed_bytes),
        hex(&psk),
        hex(&server_seed),
        hex(&server_sign),
        user_seed_hex.to_string(),
        "correct horse".to_string(),
    ];
    for secret in &secrets {
        assert!(!why.contains(secret), "show leaked a secret");
    }
    let state_text = fs::read_to_string(dir.join("state")).unwrap();
    let login_keys = fs::read_to_string(root.join("adm/mesh/login.keys")).unwrap();
    for secret in &secrets {
        assert!(!state_text.contains(secret), "state leaked a secret");
        assert!(!login_keys.contains(secret), "login.keys leaked a secret");
    }
    assert!(!login_keys.lines().any(|l| l.starts_with("key ") && l.contains('!')));

    // Re-running with no randomness at all must not rotate any identity.
    let before = snapshot_tree(&dir);
    let vault_before = fs::read(&vault).unwrap();
    let again = create_domain(root, &params(), &mut PanicRandom, 1_800_000_100).unwrap();
    assert!(!again.created);
    assert_eq!(again.server_node, report.server_node);
    assert_eq!(again.first_node, report.first_node);
    assert_eq!(again.ca_pub, report.ca_pub);
    assert_eq!(snapshot_tree(&dir), before);
    assert_eq!(fs::read(&vault).unwrap(), vault_before);

    // A different existing endpoint is accepted without touching key state.
    let mut changed = params();
    changed.endpoint = "10.0.0.25".to_string();
    let again = create_domain(root, &changed, &mut PanicRandom, 1_800_000_200).unwrap();
    assert!(!again.created);
    assert_eq!(again.endpoint, "10.0.0.25");
    assert_eq!(fs::read(dir.join("ca.key")).unwrap(), snapshot_tree(&dir)["ca.key"]);
}

#[test]
fn invite_adds_clients_without_rotating_and_reuses_r9qr1() {
    let tmp = TempRoot::new("invite");
    let root = tmp.path();
    let created = create(root);
    let dir = state_dir(root);
    let first_vault_before = fs::read(root.join("usr/glenda/lib/mesh.vault")).unwrap();
    let first_cert_before =
        fs::read(dir.join("peers").join(format!("{}.cert", created.first_node.clone().unwrap())))
            .unwrap();
    let ca_key_before = fs::read(dir.join("ca.key")).unwrap();
    let psk_before = fs::read(dir.join("dom.psk")).unwrap();
    let server_x_before = fs::read(dir.join("server.x25519")).unwrap();
    let server_sign_before = fs::read(dir.join("server.ed25519")).unwrap();

    let client_seed = [0x55u8; 32];
    let client_pub = X25519.pubkey_from_secret(&client_seed);
    let client_node = node_id_from_pubkey(&client_pub);
    let inv = invite_client(
        root,
        None,
        &InviteParams {
            client_name: "my-mac".to_string(),
            public_key: client_pub,
            user: None,
            uid: None,
            groups: None,
        },
        1_800_000_100,
    )
    .unwrap();
    assert!(!inv.reused);
    assert_eq!(inv.domain, "glenda.r9");
    assert_eq!(inv.user, "glenda");
    assert_eq!(inv.uid, 1000);
    assert_eq!(inv.node_id, hex(&client_node));
    assert!(inv.groups_mask & CPU_ACCESS_GROUP != 0);
    assert_eq!(fs::read(dir.join("ca.key")).unwrap(), ca_key_before);
    assert_eq!(fs::read(dir.join("dom.psk")).unwrap(), psk_before);
    assert_eq!(fs::read(dir.join("server.x25519")).unwrap(), server_x_before);
    assert_eq!(fs::read(dir.join("server.ed25519")).unwrap(), server_sign_before);
    assert_eq!(fs::read(root.join("usr/glenda/lib/mesh.vault")).unwrap(), first_vault_before);
    assert_eq!(
        fs::read(dir.join("peers").join(format!("{}.cert", created.first_node.clone().unwrap())))
            .unwrap(),
        first_cert_before
    );

    // Signed directory and CRL sequences advanced, preserving validity.
    let users_body = fs::read(dir.join("users")).unwrap();
    let users_sig = fs::read(dir.join("users.sig")).unwrap();
    let ca_pub = parse_hex32_file(&dir.join("ca.pub"));
    let verified = verify_signed(&DalekEd25519, &users_sig, &users_body, "glenda.r9", 0, |kid| {
        (kid == 1).then_some(ca_pub)
    })
    .unwrap();
    assert_eq!(verified.seq, 2);
    let (_, crl_header) = decode_crl_for(root);
    assert_eq!(crl_header.crl_seq(), 2);
    assert_eq!(crl_header.current_epoch(), 1);

    let client_cert_path = dir.join("peers").join(format!("{}.cert", inv.node_id));
    assert_eq!(mode(&client_cert_path), 0o644);
    let client_cert = MeshCert::from_bytes(&fs::read(&client_cert_path).unwrap()).unwrap();
    assert_eq!(client_cert.cert_flags, CertFlags::NODE | CertFlags::USER);
    assert_eq!(client_cert.static_x25519_pub, client_pub);
    assert_eq!(client_cert.serial_id(), inv.serial);
    assert_eq!(client_cert.principal_uid(), 1000);
    let (crl, header) = decode_crl_for(root);
    client_cert
        .verify_chain(
            &DalekEd25519,
            &crl,
            &authority_dir(ca_pub),
            &hash_auth_domain("glenda.r9"),
            CertFlags::NODE | CertFlags::USER,
            header.current_epoch(),
            Some(&client_pub),
        )
        .expect("client cert verifies");

    // Metadata is non-secret and the R9QR1 bundle parses with r9term-proto.
    let meta_text = fs::read_to_string(dir.join("clients/my-mac.invite")).unwrap();
    assert_eq!(mode(&dir.join("clients/my-mac.invite")), 0o644);
    assert!(meta_text.contains("client=my-mac"));
    assert!(meta_text.contains("serial="));
    assert!(!meta_text.contains("!priv"));
    assert!(!meta_text.contains(&hex(&parse_hex32_file(&dir.join("dom.psk")))));
    assert!(!meta_text.contains(&hex(&parse_hex32_file(&dir.join("ca.key")))));

    let parsed = parse_qr_uri(&inv.qr_uri).expect("r9term-proto parses URI");
    let QrEnrollmentInvite::OfflineBundle {
        domain,
        ca_kid,
        ca_ed25519_pub,
        user_cert,
        edge_cert,
        edge_dial,
        sas_digits,
        domain_psk,
    } = &parsed
    else {
        panic!("expected offline bundle");
    };
    assert_eq!(domain, "glenda.r9");
    assert_eq!(*ca_kid, 1);
    assert_eq!(*ca_ed25519_pub, ca_pub);
    assert_eq!(user_cert.to_bytes(), client_cert.to_bytes());
    assert_eq!(
        edge_cert.to_bytes(),
        MeshCert::from_bytes(
            &fs::read(dir.join("peers").join(format!("{}.cert", created.server_node))).unwrap()
        )
        .unwrap()
        .to_bytes()
    );
    assert_eq!(edge_dial, "tcp!10.0.0.24!17010");
    assert_eq!(*sas_digits, inv.sas_digits);
    assert_eq!(*domain_psk, Some(parse_hex32_file(&dir.join("dom.psk"))));
    verify_offline_invite(&parsed, &crl, header.current_epoch())
        .expect("offline invite verifies against domain CRL");
    assert_eq!(parsed.sas_digits(), inv.sas_digits);

    // The URI/QR must not carry the CA key, server keys, password, or any
    // client private key (only public certificates and the protocol PSK).
    for secret in [
        hex(&parse_hex32_file(&dir.join("ca.key"))),
        hex(&parse_hex32_file(&dir.join("server.x25519"))),
        hex(&parse_hex32_file(&dir.join("server.ed25519"))),
        hex(&client_seed),
        "correct horse".to_string(),
    ] {
        assert!(!inv.qr_uri.contains(&secret), "URI leaked secret text");
    }
    let debug = format!("{:?}", inv);
    assert!(debug.contains("<sensitive r9enroll URI>"), "{debug}");
    assert!(!debug.contains(&inv.qr_uri));

    // Add a second client; the first client's certificate stays valid.
    let second_pub = X25519.pubkey_from_secret(&[0x66u8; 32]);
    let second = invite_client(
        root,
        None,
        &InviteParams {
            client_name: "second".to_string(),
            public_key: second_pub,
            user: None,
            uid: None,
            groups: None,
        },
        1_800_000_200,
    )
    .unwrap();
    assert!(!second.reused);
    assert_ne!(second.serial, inv.serial);
    assert_eq!(fs::read(&client_cert_path).unwrap(), client_cert.to_bytes());
    assert!(state_dir(root).join("peers").join(format!("{}.cert", second.node_id)).exists());
    let (crl, header) = decode_crl_for(root);
    client_cert
        .verify_chain(
            &DalekEd25519,
            &crl,
            &authority_dir(ca_pub),
            &hash_auth_domain("glenda.r9"),
            CertFlags::NODE | CertFlags::USER,
            header.current_epoch(),
            Some(&client_pub),
        )
        .unwrap();
    // Re-inviting the same client reuses its certificate and serial.
    let again = invite_client(
        root,
        None,
        &InviteParams {
            client_name: "my-mac".to_string(),
            public_key: client_pub,
            user: None,
            uid: None,
            groups: None,
        },
        1_800_000_300,
    )
    .unwrap();
    assert!(again.reused);
    assert_eq!(again.serial, inv.serial);
    assert_eq!(again.qr_uri, inv.qr_uri);
    // Same name with a different key is refused.
    assert!(
        invite_client(
            root,
            None,
            &InviteParams {
                client_name: "my-mac".to_string(),
                public_key: second_pub,
                user: None,
                uid: None,
                groups: None,
            },
            1_800_000_400,
        )
        .is_err()
    );
}

#[test]
fn activate_restores_runtime_and_ctl_without_changes_and_verify_reports_failures() {
    let tmp = TempRoot::new("activate");
    let root = tmp.path();
    create(root);
    let dir = state_dir(root);
    let mut ctl = FactotumCtl::new();
    let mut cpusrv = FakeCpusrv::new(false);
    let report = activate(root, None, &mut ctl, &mut cpusrv, true).unwrap();
    assert_eq!(cpusrv.starts, 1);
    assert_eq!(report.cpusrv, Some(meshsetup::CpusrvOutcome::Started));
    assert_eq!(cpusrv.specs[0].dom, "glenda.r9");
    assert_eq!(cpusrv.specs[0].addr, "0.0.0.0:17010");
    assert_eq!(cpusrv.specs[0].required_groups, CPU_ACCESS_GROUP);

    let listing = ctl.listing().unwrap();
    assert!(listing.contains("proto=mesh_ca dom=glenda.r9 kid=1 epoch=1 pub="));
    assert!(listing.contains("proto=mesh_id role=server dom=glenda.r9 "));
    assert!(listing.contains("!priv?"));
    assert!(listing.lines().any(|line| line.contains("proto=mesh_id")
        && line.contains("role=server")
        && line.contains("!priv?")));
    assert!(
        listing
            .lines()
            .any(|line| line.contains("proto=mesh_peer dom=glenda.r9") && line.contains("!psk?"))
    );
    assert!(listing.contains("proto=mesh_peer dom=glenda.r9 node="));
    assert!(listing.contains("proto=mesh_crl dom=glenda.r9 path=/n/dom/glenda.r9/revoked.roar"));
    assert!(listing.contains("proto=mesh_users dom=glenda.r9 path=/n/dom/glenda.r9/users"));
    for secret in [
        hex(&parse_hex32_file(&dir.join("ca.key"))),
        hex(&parse_hex32_file(&dir.join("dom.psk"))),
        hex(&parse_hex32_file(&dir.join("server.x25519"))),
        hex(&parse_hex32_file(&dir.join("server.ed25519"))),
    ] {
        assert!(!listing.contains(&secret), "ctl listing exposed a secret");
    }
    let verified = verify(root, None, &mut ctl, &mut cpusrv).unwrap();
    assert!(verified.ok(), "{:?}", verified);
    assert!(verified.cpusrv_ready);
    let rendered = verified.render();
    assert!(!rendered.contains("FAIL"));
    assert!(!rendered.contains(&hex(&parse_hex32_file(&dir.join("dom.psk")))));

    // The same ctl projection is idempotent (no duplicate keys).
    let second = activate(root, None, &mut ctl, &mut cpusrv, true).unwrap();
    assert_eq!(second.ctl.written, 0);
    assert_eq!(second.ctl.kept, 6);
    assert_eq!(second.cpusrv, Some(meshsetup::CpusrvOutcome::AlreadyReady));
    assert_eq!(cpusrv.starts, 1);
    assert_eq!(second.projection.written, 0);

    // Simulated reboot: remove runtime namespace and login.keys, keep state.
    let state_before = snapshot_tree(&dir);
    let vault_before = fs::read(root.join("usr/glenda/lib/mesh.vault")).unwrap();
    let runtime_before = snapshot_tree(&root.join("n/dom/glenda.r9"));
    fs::remove_dir_all(root.join("n/dom")).unwrap();
    fs::remove_file(root.join("adm/mesh/login.keys")).unwrap();
    let mut fresh_ctl = FactotumCtl::new();
    let mut fresh_cpusrv = FakeCpusrv::new(false);
    let reboot = activate(root, None, &mut fresh_ctl, &mut fresh_cpusrv, true).unwrap();
    assert_eq!(reboot.cpusrv, Some(meshsetup::CpusrvOutcome::Started));
    assert_eq!(fresh_cpusrv.starts, 1);
    assert_eq!(snapshot_tree(&root.join("n/dom/glenda.r9")), runtime_before);
    assert_eq!(snapshot_tree(&dir), state_before);
    assert_eq!(fs::read(root.join("usr/glenda/lib/mesh.vault")).unwrap(), vault_before);
    let verified = verify(root, None, &mut fresh_ctl, &mut fresh_cpusrv).unwrap();
    assert!(verified.ok(), "{:?}", verified);

    // Verify reports explicit failures for runtime projection and listener.
    fs::remove_file(root.join("adm/mesh/login.keys")).unwrap();
    let mut not_ready = FakeCpusrv::new(false);
    let verified = verify(root, None, &mut fresh_ctl, &mut not_ready).unwrap();
    assert!(!verified.ok());
    let text = verified.render();
    assert!(
        text.contains("FAIL ") && text.contains("login.keys") && text.contains("cpusrv"),
        "{text}"
    );
    assert!(!text.contains(&hex(&parse_hex32_file(&dir.join("dom.psk")))));

    // Missing or corrupted persisted state fails verify.
    let missing = TempRoot::new("missing");
    assert!(verify(missing.path(), None, &mut fresh_ctl, &mut not_ready).is_err());
    assert!(verify(root, Some("other.r9"), &mut fresh_ctl, &mut not_ready).is_err());
    fs::write(dir.join("users.sig"), b"tampered").unwrap();
    assert!(verify(root, None, &mut fresh_ctl, &mut not_ready).is_err());
}

#[test]
fn join_uses_authority_identity_without_local_ca_and_checks_sas_and_groups() {
    let authority = TempRoot::new("join-authority");
    let created = create(authority.path());
    let a_dir = state_dir(authority.path());
    let ca_seed = parse_hex32_file(&a_dir.join("ca.key"));
    let ca_pub = parse_hex32_file(&a_dir.join("ca.pub"));
    let psk = parse_hex32_file(&a_dir.join("dom.psk"));
    let client_seed = [0x55u8; 32];
    let client_pub = X25519.pubkey_from_secret(&client_seed);
    let inv = invite_client(
        authority.path(),
        None,
        &InviteParams {
            client_name: "joined-client".to_string(),
            public_key: client_pub,
            user: None,
            uid: None,
            groups: None,
        },
        1_800_000_100,
    )
    .unwrap();

    let server_seed = [0x77u8; 32];
    let server_pub = X25519.pubkey_from_secret(&server_seed);
    let server_cert = domctl::issue_cert(
        &ca_seed,
        "glenda.r9",
        1,
        &server_pub,
        700,
        0,
        0,
        1,
        u16::MAX,
        CertFlags::NODE,
    );
    let crl = fs::read(a_dir.join("revoked.roar")).unwrap();
    let users = fs::read(a_dir.join("users")).unwrap();
    let users_sig = fs::read(a_dir.join("users.sig")).unwrap();
    let make_params = || JoinParams {
        domain: "glenda.r9".to_string(),
        ca_kid: 1,
        ca_pub,
        psk,
        crl: crl.clone(),
        users: users.clone(),
        users_sig: users_sig.clone(),
        server_x25519: server_seed,
        server_ed25519: None,
        server_cert,
        client_cert: None,
        client_x25519: Some(client_seed),
        endpoint: "10.0.0.24".to_string(),
        port: 17010,
        nic: Some("ether1".to_string()),
        offline_uri: Some(inv.qr_uri.clone()),
        expected_sas: Some(inv.sas_digits),
        required_groups: CPU_ACCESS_GROUP,
        first_user: Some("glenda".to_string()),
        first_password: b"join password".to_vec(),
    };

    let joined = TempRoot::new("joined");
    let mut random = FixedRandom::new(0x9999);
    let report = join_domain(joined.path(), &make_params(), &mut random, 1_800_000_200).unwrap();
    let j_dir = state_dir(joined.path());
    assert!(!j_dir.join("ca.key").exists(), "joined node must not retain ca.key");
    assert_eq!(mode(&j_dir.join("ca.pub")), 0o644);
    assert_eq!(mode(&j_dir.join("dom.psk")), 0o600);
    assert_eq!(mode(&j_dir.join("server.x25519")), 0o600);
    assert_eq!(mode(&j_dir.join("server.ed25519")), 0o600);
    for public in ["users", "users.sig", "revoked.roar", "state"] {
        assert_eq!(mode(&j_dir.join(public)), 0o644, "{public}");
    }
    assert_eq!(report.client_node.as_deref(), Some(inv.node_id.as_str()));
    assert_eq!(report.client_user, "glenda");
    assert_eq!(report.client_uid, 1000);
    assert!(report.groups_mask & CPU_ACCESS_GROUP != 0);
    assert!(report.group_names.contains(&"cpu_access".to_string()));
    assert_eq!(report.sas_digits, Some(inv.sas_digits));
    assert!(report.first_vault);
    assert_eq!(report.domain, "glenda.r9");
    assert_eq!(report.server_node, hex(&node_id_from_pubkey(&server_pub)));

    let vault = joined.path().join("usr/glenda/lib/mesh.vault");
    assert_eq!(mode(&vault), 0o600);
    let text = vault_text(joined.path(), "glenda", b"join password");
    assert_eq!(attr(&text, "!priv"), hex(&client_seed));
    let client_cert = MeshCert::from_bytes(&hex_decode(attr(&text, "cert"))).unwrap();
    assert_eq!(client_cert.static_x25519_pub, client_pub);
    let (decoded_crl, header) = decode_crl_for(joined.path());
    client_cert
        .verify_chain(
            &DalekEd25519,
            &decoded_crl,
            &authority_dir(ca_pub),
            &hash_auth_domain("glenda.r9"),
            CertFlags::NODE | CertFlags::USER,
            header.current_epoch(),
            Some(&client_pub),
        )
        .unwrap();

    // A joined node projects public trust anchor + server identity, no CA secret.
    let mut ctl = FactotumCtl::new();
    let mut cpusrv = FakeCpusrv::new(true);
    activate(joined.path(), None, &mut ctl, &mut cpusrv, false).unwrap();
    let verified = verify(joined.path(), None, &mut ctl, &mut cpusrv).unwrap();
    assert!(verified.ok(), "{:?}", verified);
    assert_eq!(verified.kind, "joined");
    let listing = ctl.listing().unwrap();
    assert!(listing.contains("proto=mesh_ca dom=glenda.r9 kid=1 epoch=1 pub="));
    assert!(!listing.contains(&hex(&ca_seed)));
    assert!(!listing.contains(&hex(&psk)));

    // Wrong SAS fails before any state is written.
    let wrong_sas = TempRoot::new("wrong-sas");
    let mut bad = make_params();
    bad.expected_sas = Some((inv.sas_digits + 1) % 1_000_000);
    let error = join_domain(wrong_sas.path(), &bad, &mut FixedRandom::new(1), 1).unwrap_err();
    assert!(error.contains("SAS mismatch"), "{error}");
    assert!(!state_dir(wrong_sas.path()).join("state").exists());
    // Wrong PSK fails too.
    let wrong_psk = TempRoot::new("wrong-psk");
    let mut bad = make_params();
    bad.psk = [0x99; 32];
    assert!(join_domain(wrong_psk.path(), &bad, &mut FixedRandom::new(1), 1).is_err());
    // Missing SAS is refused when an offline bundle is supplied.
    let no_sas = TempRoot::new("no-sas");
    let mut bad = make_params();
    bad.expected_sas = None;
    assert!(join_domain(no_sas.path(), &bad, &mut FixedRandom::new(1), 1).is_err());
    // A planted local CA key invalidates the joined state.
    fs::write(j_dir.join("ca.key"), b"planted").unwrap();
    assert!(verify(joined.path(), None, &mut ctl, &mut cpusrv).is_err());
    assert_eq!(created.domain, "glenda.r9");
}

#[test]
fn params_debug_redacts_passwords_and_keys() {
    let params = params();
    let debug = format!("{params:?}");
    assert!(debug.contains("<redacted>"));
    assert!(!debug.contains("correct horse"));
    let join = JoinParams {
        domain: "glenda.r9".to_string(),
        ca_kid: 1,
        ca_pub: [1; 32],
        psk: [2; 32],
        crl: Vec::new(),
        users: Vec::new(),
        users_sig: Vec::new(),
        server_x25519: [3; 32],
        server_ed25519: Some([4; 32]),
        server_cert: MeshCert::empty(),
        client_cert: None,
        client_x25519: Some([5; 32]),
        endpoint: "10.0.0.24".to_string(),
        port: 17010,
        nic: None,
        offline_uri: Some("r9enroll://v1/secret".to_string()),
        expected_sas: Some(123456),
        required_groups: 0,
        first_user: None,
        first_password: b"join password".to_vec(),
    };
    let debug = format!("{join:?}");
    assert!(!debug.contains("join password"), "{debug}");
    assert!(!debug.contains("02020202"), "{debug}");
    assert!(!debug.contains("r9enroll://v1/secret"), "{debug}");
    assert!(debug.contains("<redacted>") && debug.contains("<sensitive>"));
}

#[test]
fn parse_offline_invite_redacts_psk_in_debug() {
    let tmp = TempRoot::new("parse");
    create(tmp.path());
    let pubkey = X25519.pubkey_from_secret(&[0x21u8; 32]);
    let inv = invite_client(
        tmp.path(),
        None,
        &InviteParams {
            client_name: "client".to_string(),
            public_key: pubkey,
            user: None,
            uid: None,
            groups: None,
        },
        1,
    )
    .unwrap();
    let parsed = parse_offline_invite(&inv.qr_uri).unwrap();
    assert_eq!(parsed.domain, "glenda.r9");
    assert_eq!(parsed.sas_digits, inv.sas_digits);
    assert_eq!(parsed.groups_mask, inv.groups_mask);
    let debug = format!("{parsed:?}");
    assert!(debug.contains("<redacted>"));
    assert!(!debug.contains(&hex(&parse_hex32_file(&state_dir(tmp.path()).join("dom.psk")))));
    assert!(parse_offline_invite("r9enroll://v1/bad").is_err());
}
