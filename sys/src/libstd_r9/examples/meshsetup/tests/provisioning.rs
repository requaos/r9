mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use common::{
    FactotumCtl, FakeCpusrv, FixedRandom, PanicRandom, TempRoot, hex, mode, parse_hex32_file,
    snapshot_tree,
};
use crypto::identity::directory::VerifiedDirectory;
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlState, Domain, Gid,
    IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::node_id_from_pubkey;
use meshsetup::{
    CPU_ACCESS_GID, CreateParams, Ctl, Groups, InviteParams, JoinParams, activate, create_domain,
    default_user_groups, format_groups, invite_client, join_domain, now_unix, parse_groups,
    parse_offline_invite, show, verify,
};
use r9term_proto::enrollment::{EnrollmentQr, ParsedBundle, QrKind};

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
        first_groups: default_user_groups(),
        first_password: b"correct horse".to_vec(),
        kid: 1,
        epoch: 1,
    }
}

fn create(root: &Path) -> meshsetup::CreateReport {
    let mut random = FixedRandom::new(0x1234_5678_9abc_def0);
    create_domain(root, &params(), &mut random, now_unix()).unwrap()
}

fn state_dir(root: &Path) -> std::path::PathBuf {
    root.join("adm/mesh/glenda.r9")
}

fn state_fields(root: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(state_dir(root).join("state"))
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect()
}

fn root_pin(root: &Path) -> (RootPin, [u8; 32]) {
    let fields = state_fields(root);
    let ca_seed = if state_dir(root).join("ca.key").exists() {
        let seed = parse_hex32_file(&state_dir(root).join("ca.key"));
        let pubkey = parse_hex32_file(&state_dir(root).join("ca.pub"));
        assert_eq!(DalekEd25519.pubkey_from_seed(&seed), pubkey);
        seed
    } else {
        [0u8; 32]
    };
    let ca_pub = parse_hex32_file(&state_dir(root).join("ca.pub"));
    let issuer_hex = fields.get("issuer").unwrap();
    let issuer_bytes: [u8; 16] = hex_decode(issuer_hex).try_into().unwrap();
    let kid = fields.get("kid").unwrap().parse::<u16>().unwrap();
    let pin = RootPin {
        domain: Domain::from_name(&fields["domain"]),
        key: AuthorityKey {
            issuer_id: IssuerId::new(issuer_bytes).unwrap(),
            kid: KeyId::new(kid).unwrap(),
            ed25519_pub: ca_pub,
        },
    };
    (pin, ca_seed)
}

fn fresh_crl_state(root: &Path, pin: &RootPin) -> CrlState {
    let path = state_dir(root).join("revoked.roar");
    let raw = fs::read(&path).unwrap();
    let published = fs::metadata(&path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let verified = VerifiedCrl::verify(&raw, pin, published).expect("canonical CRL verifies");
    let mut state = CrlState::default();
    state.publish(verified, now_unix()).expect("fresh CRL");
    state
}

fn verify_credential(root: &Path, raw: &[u8], pubkey: &[u8; 32]) -> ParsedCredential {
    let (pin, _) = root_pin(root);
    let crl = fresh_crl_state(root, &pin);
    let fresh = crl.fresh(now_unix()).unwrap();
    let parsed = ParsedCredential::from_bytes(raw).unwrap();
    parsed.verify(&pin, pubkey, fresh.fields().current_epoch, &fresh).unwrap();
    parsed
}

fn vault_text(root: &Path, user: &str, password: &[u8]) -> String {
    let raw = fs::read(root.join(format!("usr/{user}/lib/mesh.vault"))).unwrap();
    let plain = factotum::vault::open(password, &raw).unwrap();
    String::from_utf8(plain.bytes().to_vec()).unwrap()
}

fn invite(root: &Path, name: &str, client_seed: &[u8; 32], beacon_seed: &[u8; 32]) -> meshsetup::Invitation {
    let client_pub = X25519.pubkey_from_secret(client_seed);
    let beacon_pub = DalekEd25519.pubkey_from_seed(beacon_seed);
    invite_client(
        root,
        None,
        &InviteParams {
            client_name: name.to_string(),
            public_key: client_pub,
            beacon_signing_public_key: Some(beacon_pub),
            user: None,
            uid: None,
            groups: None,
        },
        now_unix(),
    )
    .unwrap()
}

fn mint_server_credential(
    root: &Path,
    serial: u64,
    server_pub: [u8; 32],
    beacon_pub: [u8; 32],
) -> Vec<u8> {
    let (pin, ca_seed) = root_pin(root);
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin.domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: pin.key.kid,
        valid_from: 1,
        expires: u16::MAX,
        static_x25519_pub: server_pub,
        beacon_signing_pub: beacon_pub,
        subject: Subject::Node,
    };
    let leaf = BundledCertificate::sign(fields, &ds::idset64::IdSet64::new(), &ca_seed).unwrap();
    ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap()
}

fn unix_mtime(path: &Path) -> u64 {
    fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn create_is_idempotent_with_canonical_artifacts_modes_and_verifiable_identities() {
    let tmp = TempRoot::new("create");
    let root = tmp.path();
    let report = create(root);
    meshsetup::project_runtime(root, None).unwrap();
    assert!(report.created);
    assert_eq!(report.domain, "glenda.r9");
    assert_eq!(report.first_user, "glenda");
    assert_eq!(report.first_uid, 1000);
    assert!(report.first_groups.contains(CPU_ACCESS_GID));
    assert_eq!(report.first_groups, default_user_groups());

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
    let vault_raw = fs::read(&vault).unwrap();
    assert!(vault_raw.starts_with(b"R9VAULT\0"), "canonical vault magic");
    assert!(!vault_raw.starts_with(b"R9VAULT\n"), "legacy vault magic rejected");

    let first_node = report.first_node.clone().expect("first user node");
    assert_eq!(mode(&dir.join("peers").join(format!("{first_node}.cred"))), 0o644);
    assert_eq!(mode(&dir.join("peers").join(format!("{}.cred", report.server_node))), 0o644);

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

    let (pin, _) = root_pin(root);
    assert_eq!(report.ca_pub, hex(&ca_pub));
    assert_eq!(report.issuer_id, pin.key.issuer_id.to_string());
    let crl_raw = fs::read(dir.join("revoked.roar")).unwrap();
    assert!(crl_raw.starts_with(b"R9CRL\0\0\0"));
    let verified_crl = VerifiedCrl::verify(&crl_raw, &pin, unix_mtime(&dir.join("revoked.roar")))
        .expect("CRL verifies under canonical root");
    assert_eq!(verified_crl.fields().seq, 1);
    assert_eq!(verified_crl.fields().current_epoch, 1);

    let server_cred = fs::read(dir.join("peers").join(format!("{}.cred", report.server_node))).unwrap();
    assert!(server_cred.starts_with(b"R9CRED\0\0"));
    let server = verify_credential(root, &server_cred, &server_pub);
    let leaf = server.leaf();
    assert_eq!(leaf.fields.subject, Subject::Node);
    assert_eq!(leaf.fields.static_x25519_pub, server_pub);
    assert_eq!(leaf.fields.beacon_signing_pub(), Some(&DalekEd25519.pubkey_from_seed(&server_sign)));
    assert_eq!(leaf.fields.reference.issuer_id, pin.key.issuer_id);
    assert_eq!(leaf.fields.issuer_kid, pin.key.kid);

    let users_body = fs::read(dir.join("users")).unwrap();
    let users_sig = fs::read(dir.join("users.sig")).unwrap();
    assert!(users_sig.starts_with(b"R9US\0\0"));
    let verified = VerifiedDirectory::verify(&users_sig, &users_body, &pin, 0).expect("users verify");
    assert_eq!(verified.sequence(), 1);
    assert_eq!(verified.user_name(Uid::new(1000).unwrap()), Some("glenda"));
    assert_eq!(verified.groups(), &[(Gid(0), "cpu_access"), (Gid(1), "compute")]);
    let users_text = String::from_utf8(users_body).unwrap();
    assert!(users_text.contains("1000:glenda::"));
    assert!(users_text.contains("g0:cpu_access::"));
    assert!(users_text.contains("g1:compute::"));
    assert!(!users_text.contains("g0x"));

    let text = vault_text(root, "glenda", b"correct horse");
    assert!(text.starts_with("key proto=mesh_id dom=glenda.r9 uid=1000 issuer="), "{text}");
    assert!(text.contains(&format!("issuer={} ", pin.key.issuer_id)), "{text}");
    assert!(!text.contains("mesh_id_v2"));
    assert!(!text.contains("cert="));
    let user_seed_hex = attr(&text, "!priv");
    let user_seed: [u8; 32] = hex_decode(user_seed_hex).try_into().unwrap();
    let user_pub = X25519.pubkey_from_secret(&user_seed);
    assert_ne!(user_seed, server_seed);
    let cred_digest = attr(&text, "cred");
    let companion = root.join("usr/glenda/lib").join(cred_digest);
    assert_eq!(mode(&companion), 0o400);
    let user_cred = fs::read(&companion).unwrap();
    assert_eq!(user_cred, fs::read(dir.join("peers").join(format!("{first_node}.cred"))).unwrap());
    assert_eq!(factotum::vault::identity::companion_basename(&user_cred), cred_digest);
    let user_cert = verify_credential(root, &user_cred, &user_pub);
    assert_eq!(user_cert.leaf().fields.subject, Subject::User(Uid::new(1000).unwrap()));
    assert_eq!(user_cert.leaf().fields.static_x25519_pub, user_pub);
    assert_eq!(user_cert.leaf().fields.reference.serial.to_string(), attr(&text, "serial"));

    // No temp files and no secrets in show/state/public files.
    let tree = snapshot_tree(root);
    assert!(!tree.keys().any(|name| name.contains(".tmp.")), "{:?}", tree.keys());
    assert!(!tree.keys().any(|name| name.contains(".companion.")), "{:?}", tree.keys());
    let why = show(root, None).unwrap().render();
    assert!(why.contains("domain=glenda.r9"));
    assert!(why.contains(&report.server_public_key));
    assert!(why.contains("groups=0,1"));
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
    assert!(!state_text.contains("version="));
    assert!(state_text.contains("issuer="));
    let login_keys = fs::read_to_string(root.join("adm/mesh/login.keys")).unwrap();
    assert!(login_keys.contains(&format!("issuer={}", pin.key.issuer_id)));
    for secret in &secrets {
        assert!(!state_text.contains(secret), "state leaked a secret");
        assert!(!login_keys.contains(secret), "login.keys leaked a secret");
    }
    assert!(!login_keys.lines().any(|l| l.starts_with("key ") && l.contains('!')));

    // Re-running with no randomness at all must not rotate any identity.
    let before = snapshot_tree(&dir);
    let vault_before = fs::read(&vault).unwrap();
    let again = create_domain(root, &params(), &mut PanicRandom, now_unix()).unwrap();
    assert!(!again.created);
    assert_eq!(again.server_node, report.server_node);
    assert_eq!(again.first_node, report.first_node);
    assert_eq!(again.ca_pub, report.ca_pub);
    assert_eq!(snapshot_tree(&dir), before);
    assert_eq!(fs::read(&vault).unwrap(), vault_before);

    // A different existing endpoint is accepted without touching key state.
    let mut changed = params();
    changed.endpoint = "10.0.0.25".to_string();
    let again = create_domain(root, &changed, &mut PanicRandom, now_unix()).unwrap();
    assert!(!again.created);
    assert_eq!(again.endpoint, "10.0.0.25");
    assert_eq!(fs::read(dir.join("ca.key")).unwrap(), snapshot_tree(&dir)["ca.key"]);
}

#[test]
fn invite_adds_clients_without_rotating_and_uses_canonical_enrollment() {
    let tmp = TempRoot::new("invite");
    let root = tmp.path();
    let created = create(root);
    let dir = state_dir(root);
    let first_vault_before = fs::read(root.join("usr/glenda/lib/mesh.vault")).unwrap();
    let first_cert_before =
        fs::read(dir.join("peers").join(format!("{}.cred", created.first_node.clone().unwrap())))
            .unwrap();
    let ca_key_before = fs::read(dir.join("ca.key")).unwrap();
    let psk_before = fs::read(dir.join("dom.psk")).unwrap();
    let server_x_before = fs::read(dir.join("server.x25519")).unwrap();
    let server_sign_before = fs::read(dir.join("server.ed25519")).unwrap();

    let client_seed = [0x55u8; 32];
    let beacon_seed = [0x56u8; 32];
    let client_pub = X25519.pubkey_from_secret(&client_seed);
    let beacon_pub = DalekEd25519.pubkey_from_seed(&beacon_seed);
    let client_node = node_id_from_pubkey(&client_pub);
    let inv = invite(root, "my-mac", &client_seed, &beacon_seed);
    assert!(!inv.reused);
    assert_eq!(inv.domain, "glenda.r9");
    assert_eq!(inv.user, "glenda");
    assert_eq!(inv.uid, 1000);
    assert_eq!(inv.node_id, hex(&client_node));
    assert!(inv.groups.contains(CPU_ACCESS_GID));
    assert_eq!(inv.groups, default_user_groups());
    assert_eq!(fs::read(dir.join("ca.key")).unwrap(), ca_key_before);
    assert_eq!(fs::read(dir.join("dom.psk")).unwrap(), psk_before);
    assert_eq!(fs::read(dir.join("server.x25519")).unwrap(), server_x_before);
    assert_eq!(fs::read(dir.join("server.ed25519")).unwrap(), server_sign_before);
    assert_eq!(fs::read(root.join("usr/glenda/lib/mesh.vault")).unwrap(), first_vault_before);
    assert_eq!(
        fs::read(dir.join("peers").join(format!("{}.cred", created.first_node.clone().unwrap())))
            .unwrap(),
        first_cert_before
    );

    // Signed directory advanced; CRL stays at the authority's published sequence.
    let users_body = fs::read(dir.join("users")).unwrap();
    let users_sig = fs::read(dir.join("users.sig")).unwrap();
    let (pin, _) = root_pin(root);
    let verified = VerifiedDirectory::verify(&users_sig, &users_body, &pin, 0).unwrap();
    assert_eq!(verified.sequence(), 2);
    let crl = VerifiedCrl::verify(
        &fs::read(dir.join("revoked.roar")).unwrap(),
        &pin,
        unix_mtime(&dir.join("revoked.roar")),
    )
    .unwrap();
    assert_eq!(crl.fields().seq, 1);
    assert_eq!(crl.fields().current_epoch, 1);

    let client_cred_path = dir.join("peers").join(format!("{}.cred", inv.node_id));
    assert_eq!(mode(&client_cred_path), 0o644);
    let client_cred = fs::read(&client_cred_path).unwrap();
    assert!(client_cred.starts_with(b"R9CRED\0\0"));
    let client_cert = verify_credential(root, &client_cred, &client_pub);
    let client_leaf = client_cert.leaf();
    assert_eq!(client_leaf.fields.subject, Subject::User(Uid::new(1000).unwrap()));
    assert_eq!(client_leaf.fields.static_x25519_pub, client_pub);
    assert_eq!(client_leaf.fields.beacon_signing_pub(), Some(&beacon_pub));
    assert_eq!(client_leaf.fields.reference.serial.get(), inv.serial);
    assert_eq!(client_leaf.fields.reference.issuer_id, pin.key.issuer_id);

    // Metadata is non-secret and canonical.
    let meta_text = fs::read_to_string(dir.join("clients/my-mac.invite")).unwrap();
    assert_eq!(mode(&dir.join("clients/my-mac.invite")), 0o644);
    assert!(meta_text.contains("client=my-mac"));
    assert!(meta_text.contains(&format!("serial={}", inv.serial)));
    assert!(meta_text.contains(&format!("cred=peers/{}.cred", inv.node_id)));
    assert!(!meta_text.contains("version="));
    assert!(!meta_text.contains("!priv"));
    assert!(!meta_text.contains(&hex(&parse_hex32_file(&dir.join("dom.psk")))));
    assert!(!meta_text.contains(&hex(&parse_hex32_file(&dir.join("ca.key")))));

    // Canonical offline bundle, verification QR, URI, and SAS.
    assert!(inv.bundle.starts_with(b"R9ENROL\0"));
    assert!(!inv.bundle.windows(5).any(|w| w == b"R9QR1" || w == b"R9EB1"));
    assert!(inv.qr_uri.starts_with("r9enroll://"));
    assert!(!inv.qr_uri.contains("r9enroll://v1/"));
    assert!(!inv.qr_uri.contains("r9enroll://v2/"));
    let parsed = EnrollmentQr::from_uri(&inv.qr_uri).expect("canonical QR parses");
    assert_eq!(parsed.domain(), "glenda.r9");
    assert_eq!(parsed.gateway(), "tcp!10.0.0.24!17010");
    assert_eq!(parsed.anchor(), &pin);
    assert_eq!(parsed.sas_digits(), inv.sas_digits);
    let QrKind::OfflineFile { file_bytes, .. } = parsed.kind() else {
        panic!("expected offline file QR");
    };
    assert_eq!(*file_bytes as usize, inv.bundle.len());
    parsed.check_file_commitment(&inv.bundle).unwrap();
    let bundle = ParsedBundle::from_bytes(&inv.bundle).unwrap();
    assert_eq!(bundle.root(), &pin);
    assert_eq!(bundle.credential_bytes().0, client_cred.as_slice());
    let server_cred = fs::read(dir.join("peers").join(format!("{}.cred", created.server_node))).unwrap();
    assert_eq!(bundle.credential_bytes().1, server_cred.as_slice());
    assert!(!inv.bundle.windows(32).any(|w| w == parse_hex32_file(&dir.join("dom.psk"))));
    assert!(!inv.qr_uri.contains(&hex(&parse_hex32_file(&dir.join("dom.psk")))));

    // The offline material carries no PSK and redacts credentials in Debug.
    let material = parse_offline_invite(&inv.qr_uri, &inv.bundle).unwrap();
    assert_eq!(material.domain, "glenda.r9");
    assert_eq!(material.sas_digits, inv.sas_digits);
    assert_eq!(material.groups, inv.groups);
    assert_eq!(material.uid, 1000);
    assert_eq!(material.serial, inv.serial);
    assert_eq!(material.root_issuer, *pin.key.issuer_id.as_bytes());
    let debug = format!("{material:?}");
    assert!(debug.contains("<sensitive credential>"), "{debug}");
    assert!(!debug.contains(&hex(&client_cred)));

    // Old URI schemes and magics are rejected without fallback.
    assert!(EnrollmentQr::from_uri(&inv.qr_uri.replacen("r9enroll://", "r9enroll://v1/", 1)).is_err());
    assert!(EnrollmentQr::from_uri(&inv.qr_uri.replacen("r9enroll://", "r9enroll://v2/", 1)).is_err());
    let wrong_qr = inv.qr_uri.replacen("r9enroll://", "r9enroll://v1/", 1);
    assert!(parse_offline_invite(&wrong_qr, &inv.bundle).is_err());
    let mut old_bundle = inv.bundle.clone();
    old_bundle[..8].copy_from_slice(b"R9ENROL2");
    assert!(parse_offline_invite(&inv.qr_uri, &old_bundle).is_err());
    let mut altered = inv.bundle.clone();
    altered[100] ^= 1;
    assert!(parse_offline_invite(&inv.qr_uri, &altered).is_err());

    // The URI/QR bundle must not carry private keys or passwords.
    for secret in [
        hex(&parse_hex32_file(&dir.join("ca.key"))),
        hex(&parse_hex32_file(&dir.join("server.x25519"))),
        hex(&parse_hex32_file(&dir.join("server.ed25519"))),
        hex(&client_seed),
        "correct horse".to_string(),
    ] {
        assert!(!inv.qr_uri.contains(&secret), "URI leaked secret text");
    }
    let debug = format!("{inv:?}");
    assert!(debug.contains("<sensitive r9enroll URI>"), "{debug}");
    assert!(debug.contains("<sensitive enrollment bundle>"), "{debug}");
    assert!(!debug.contains(&inv.qr_uri));

    // Add a second client; the first client's credential stays valid.
    let second_seed = [0x66u8; 32];
    let second_beacon = [0x67u8; 32];
    let second = invite(root, "second", &second_seed, &second_beacon);
    assert!(!second.reused);
    assert_ne!(second.serial, inv.serial);
    assert_eq!(fs::read(&client_cred_path).unwrap(), client_cred);
    assert!(state_dir(root).join("peers").join(format!("{}.cred", second.node_id)).exists());
    let second_pub = X25519.pubkey_from_secret(&second_seed);
    verify_credential(root, &fs::read(&client_cred_path).unwrap(), &client_pub);
    verify_credential(
        root,
        &fs::read(state_dir(root).join("peers").join(format!("{}.cred", second.node_id))).unwrap(),
        &second_pub,
    );
    // Re-inviting the same client reuses its credential and serial.
    let again = invite(root, "my-mac", &client_seed, &beacon_seed);
    assert!(again.reused);
    assert_eq!(again.serial, inv.serial);
    assert_eq!(again.qr_uri, inv.qr_uri);
    assert_eq!(again.bundle, inv.bundle);
    // Same name with a different key is refused; so is an old group mask.
    assert!(
        invite_client(
            root,
            None,
            &InviteParams {
                client_name: "my-mac".to_string(),
                public_key: second_pub,
                beacon_signing_public_key: Some(DalekEd25519.pubkey_from_seed(&second_beacon)),
                user: None,
                uid: None,
                groups: None,
            },
            now_unix(),
        )
        .is_err()
    );
    assert!(parse_groups("0x3").is_err());
}

#[test]
fn activate_restores_runtime_and_ctl_without_changes_and_verify_reports_failures() {
    let tmp = TempRoot::new("activate");
    let root = tmp.path();
    let created = create(root);
    let dir = state_dir(root);
    let mut ctl = FactotumCtl::new();
    ctl.seed_domain_files(root, "glenda.r9");
    let mut cpusrv = FakeCpusrv::new(false);
    let report = activate(root, None, &mut ctl, &mut cpusrv, true).unwrap();
    assert_eq!(cpusrv.starts, 1);
    assert_eq!(report.cpusrv, Some(meshsetup::CpusrvOutcome::Started));
    assert_eq!(cpusrv.specs[0].dom, "glenda.r9");
    assert_eq_spec(&cpusrv.specs[0]);

    let (pin, _) = root_pin(root);
    let listing = ctl.listing().unwrap();
    assert!(listing.contains(&format!(
        "proto=mesh_ca dom=glenda.r9 kid=1 epoch=1 pub={} issuer={}",
        hex(&parse_hex32_file(&dir.join("ca.pub"))),
        pin.key.issuer_id
    )));
    assert!(listing.contains("proto=mesh_id role=server dom=glenda.r9 "));
    assert!(listing.contains("issuer="));
    assert!(listing.contains("cred="));
    assert!(listing.contains("!priv?"));
    assert!(listing.contains("!sign?"));
    assert!(!listing.contains("cert="));
    assert!(
        listing
            .lines()
            .any(|line| line.contains("proto=mesh_id")
                && line.contains("role=server")
                && line.contains("!priv?")
                && line.contains("!sign?"))
    );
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
    assert_eq!(verified.users_seq, 1);
    assert_eq!(verified.crl_seq, 1);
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
    fresh_ctl.seed_domain_files(root, "glenda.r9");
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
    // Restore login.keys before tampering other files.
    activate(root, None, &mut fresh_ctl, &mut FakeCpusrv::new(true), false).unwrap();
    let users_sig = fs::read(dir.join("users.sig")).unwrap();
    fs::write(dir.join("users.sig"), b"tampered").unwrap();
    assert!(verify(root, None, &mut fresh_ctl, &mut not_ready).is_err());
    fs::write(dir.join("users.sig"), &users_sig).unwrap();

    // Legacy CRL and vault magics are rejected explicitly.
    let crl_path = dir.join("revoked.roar");
    let crl_raw = fs::read(&crl_path).unwrap();
    let mut legacy_crl = crl_raw.clone();
    legacy_crl[4] = 0;
    assert_ne!(&legacy_crl[..8], b"R9CRL\0\0\0");
    fs::write(&crl_path, &legacy_crl).unwrap();
    assert!(verify(root, None, &mut fresh_ctl, &mut not_ready).is_err());
    fs::write(&crl_path, &crl_raw).unwrap();
    let vault_path = root.join("usr/glenda/lib/mesh.vault");
    let vault_raw = fs::read(&vault_path).unwrap();
    let mut legacy_vault = vault_raw.clone();
    legacy_vault[..8].copy_from_slice(b"R9VAULT\n");
    assert!(factotum::vault::open(b"correct horse", &legacy_vault).is_err());
    fs::write(&vault_path, &legacy_vault).unwrap();
    let verified = verify(root, None, &mut fresh_ctl, &mut not_ready).unwrap();
    assert!(verified.failures.iter().any(|f| f.contains("vault")), "{:?}", verified.failures);
    fs::write(&vault_path, &vault_raw).unwrap();
    assert_eq!(created.domain, "glenda.r9");
}

fn assert_eq_spec(spec: &meshsetup::CpusrvSpec) {
    assert_eq!(spec.addr, "0.0.0.0:17010");
    assert_eq!(spec.service, "cpu");
    assert_eq!(spec.profile, "cpu");
    assert_eq!(spec.rpc, "/mnt/factotum/rpc");
    assert_eq!(spec.publication, "/n/dom/glenda.r9");
    assert_eq!(spec.receipt, "/n/dom/glenda.r9/receipt");
    assert_eq!(spec.epoch_floor, 1);
    let args = spec.args();
    assert_eq!(args[0], "serve");
    assert_eq!(args[1], "addr=0.0.0.0:17010");
    assert_eq!(args[2], "dom=glenda.r9");
    assert_eq!(args[3], "service=cpu");
    assert_eq!(args[4], "user=glenda");
    assert_eq!(args[5], "uid=1000");
    assert_eq!(args[6], "profile=cpu");
    assert_eq!(args[7], "rpc=/mnt/factotum/rpc");
    assert_eq!(args[8], "publication=/n/dom/glenda.r9");
    assert_eq!(args[9], "receipt=/n/dom/glenda.r9/receipt");
    assert!(args[10].starts_with("witness="));
    assert_eq!(args[10].len(), "witness=".len() + 64);
    assert!(args[11].starts_with("node_digest="));
    assert_eq!(args[11].len(), "node_digest=".len() + 64);
    assert_eq!(args[12], "epoch_floor=1");
    assert_eq!(args.len(), 13);
    assert_eq!(meshsetup::CpusrvSpec::parse_args(&args).unwrap().args(), args);
    let joined = args.join(" ");
    assert!(!joined.contains("factotum_rpc=") && !joined.contains("required_groups="));
    assert!(!joined.contains("groups_mask="));
    assert!(!joined.contains("crl="));
}

#[test]
fn join_uses_authority_identity_without_local_ca_and_checks_sas_and_groups() {
    let authority = TempRoot::new("join-authority");
    let created = create(authority.path());
    let a_dir = state_dir(authority.path());
    let (pin, _) = root_pin(authority.path());
    let ca_seed = parse_hex32_file(&a_dir.join("ca.key"));
    let ca_pub = parse_hex32_file(&a_dir.join("ca.pub"));
    let psk = parse_hex32_file(&a_dir.join("dom.psk"));
    let client_seed = [0x55u8; 32];
    let client_beacon = [0x56u8; 32];
    let inv = invite(authority.path(), "joined-client", &client_seed, &client_beacon);
    let client_pub = X25519.pubkey_from_secret(&client_seed);
    let expected_node: [u8; 16] = hex_decode(&inv.node_id).try_into().unwrap();
    assert_eq!(node_id_from_pubkey(&client_pub), expected_node);

    let server_seed = [0x77u8; 32];
    let server_beacon_seed = [0x78u8; 32];
    let server_pub = X25519.pubkey_from_secret(&server_seed);
    let server_credential = mint_server_credential(
        authority.path(),
        700,
        server_pub,
        DalekEd25519.pubkey_from_seed(&server_beacon_seed),
    );
    let crl = fs::read(a_dir.join("revoked.roar")).unwrap();
    let crl_published_unix = unix_mtime(&a_dir.join("revoked.roar"));
    let users = fs::read(a_dir.join("users")).unwrap();
    let users_sig = fs::read(a_dir.join("users.sig")).unwrap();
    let required = parse_groups("cpu_access").unwrap();
    let make_params = || JoinParams {
        domain: "glenda.r9".to_string(),
        root_issuer: *pin.key.issuer_id.as_bytes(),
        ca_kid: 1,
        ca_pub,
        psk,
        crl: crl.clone(),
        crl_published_unix,
        users: users.clone(),
        users_sig: users_sig.clone(),
        server_x25519: server_seed,
        server_ed25519: Some(server_beacon_seed),
        server_credential: server_credential.clone(),
        client_credential: None,
        client_x25519: Some(client_seed),
        client_sign: Some(client_beacon),
        endpoint: "10.0.0.24".to_string(),
        port: 17010,
        nic: Some("ether1".to_string()),
        offline_bundle: Some(inv.bundle.clone()),
        qr_uri: Some(inv.qr_uri.clone()),
        expected_sas: Some(inv.sas_digits),
        required_groups: required.clone(),
        first_user: Some("glenda".to_string()),
        first_password: b"join password".to_vec(),
    };

    let joined = TempRoot::new("joined");
    let mut random = FixedRandom::new(0x9999);
    let report = join_domain(joined.path(), &make_params(), &mut random, now_unix()).unwrap();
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
    assert!(report.groups.contains(CPU_ACCESS_GID));
    assert!(report.group_names.contains(&"cpu_access".to_string()));
    assert_eq!(report.sas_digits, Some(inv.sas_digits));
    assert!(report.first_vault);
    assert_eq!(report.domain, "glenda.r9");
    assert_eq!(report.server_node, hex(&node_id_from_pubkey(&server_pub)));
    assert_eq!(report.root_issuer, pin.key.issuer_id.to_string());

    let vault = joined.path().join("usr/glenda/lib/mesh.vault");
    assert_eq!(mode(&vault), 0o600);
    let text = vault_text(joined.path(), "glenda", b"join password");
    assert_eq!(attr(&text, "!priv"), hex(&client_seed));
    assert_eq!(attr(&text, "!sign"), hex(&client_beacon));
    let digest = attr(&text, "cred");
    let companion = joined.path().join("usr/glenda/lib").join(digest);
    assert_eq!(mode(&companion), 0o400);
    let client_cred = fs::read(&companion).unwrap();
    let client_cert = verify_credential(joined.path(), &client_cred, &client_pub);
    assert_eq!(client_cert.leaf().fields.static_x25519_pub, client_pub);
    assert_eq!(client_cert.leaf().fields.beacon_signing_pub(), Some(&DalekEd25519.pubkey_from_seed(&client_beacon)));

    // A joined node projects public trust anchor + server identity, no CA secret.
    let mut ctl = FactotumCtl::new();
    ctl.seed_domain_files(joined.path(), "glenda.r9");
    let mut cpusrv = FakeCpusrv::new(true);
    activate(joined.path(), None, &mut ctl, &mut cpusrv, false).unwrap();
    let verified = verify(joined.path(), None, &mut ctl, &mut cpusrv).unwrap();
    assert!(verified.ok(), "{:?}", verified);
    assert_eq!(verified.kind, "joined");
    let listing = ctl.listing().unwrap();
    assert!(listing.contains(&format!(
        "proto=mesh_ca dom=glenda.r9 kid=1 epoch=1 pub={} issuer={}",
        hex(&parse_hex32_file(&a_dir.join("ca.pub"))),
        pin.key.issuer_id
    )));
    assert!(!listing.contains(&hex(&ca_seed)));
    assert!(!listing.contains(&hex(&psk)));

    assert_eq_spec(&meshsetup::runtime::cpusrv_spec(joined.path(), None).unwrap());

    // Wrong SAS fails before any state is written.
    let wrong_sas = TempRoot::new("wrong-sas");
    let mut bad = make_params();
    bad.expected_sas = Some((inv.sas_digits + 1) % 1_000_000);
    let error = join_domain(wrong_sas.path(), &bad, &mut FixedRandom::new(1), now_unix()).unwrap_err();
    assert!(error.contains("SAS mismatch"), "{error}");
    assert!(!state_dir(wrong_sas.path()).join("state").exists());
    // An omitted server signing key is derived with the canonical join label.
    let derived = {
        let mut msg = Vec::new();
        msg.extend_from_slice(b"r9 meshsetup join sign\0");
        msg.extend_from_slice(&server_seed);
        crypto::mac::blake3_hash(&msg)
    };
    let derived_seed = TempRoot::new("derived-sign");
    let mut derived_params = make_params();
    derived_params.server_ed25519 = None;
    derived_params.server_credential = mint_server_credential(
        authority.path(),
        701,
        server_pub,
        DalekEd25519.pubkey_from_seed(&derived),
    );
    join_domain(derived_seed.path(), &derived_params, &mut FixedRandom::new(2), now_unix()).unwrap();
    let saved_sign = fs::read_to_string(state_dir(derived_seed.path()).join("server.ed25519")).unwrap();
    assert_eq!(saved_sign.trim(), hex(&derived));
    // Zero PSK fails too.
    let wrong_psk = TempRoot::new("wrong-psk");
    let mut bad = make_params();
    bad.psk = [0; 32];
    assert!(join_domain(wrong_psk.path(), &bad, &mut FixedRandom::new(1), now_unix()).is_err());
    // Missing SAS is refused when an offline bundle is supplied.
    let no_sas = TempRoot::new("no-sas");
    let mut bad = make_params();
    bad.expected_sas = None;
    assert!(join_domain(no_sas.path(), &bad, &mut FixedRandom::new(1), now_unix()).is_err());
    // Wrong client key is refused.
    let wrong_key = TempRoot::new("wrong-key");
    let mut bad = make_params();
    bad.client_x25519 = Some([0x99u8; 32]);
    assert!(join_domain(wrong_key.path(), &bad, &mut FixedRandom::new(1), now_unix()).is_err());
    // Missing required groups are refused.
    let missing_group = TempRoot::new("missing-group");
    let mut bad = make_params();
    bad.required_groups = parse_groups("999").unwrap();
    assert!(join_domain(missing_group.path(), &bad, &mut FixedRandom::new(1), now_unix()).is_err());
    // Legacy URI/bundle are refused.
    let old_uri = TempRoot::new("old-uri");
    let mut bad = make_params();
    bad.qr_uri = Some(inv.qr_uri.replacen("r9enroll://", "r9enroll://v1/", 1));
    assert!(join_domain(old_uri.path(), &bad, &mut FixedRandom::new(1), now_unix()).is_err());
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
        root_issuer: [9; 16],
        ca_kid: 1,
        ca_pub: [1; 32],
        psk: [2; 32],
        crl: Vec::new(),
        crl_published_unix: 0,
        users: Vec::new(),
        users_sig: Vec::new(),
        server_x25519: [3; 32],
        server_ed25519: Some([4; 32]),
        server_credential: Vec::new(),
        client_credential: None,
        client_x25519: Some([5; 32]),
        client_sign: Some([6; 32]),
        endpoint: "10.0.0.24".to_string(),
        port: 17010,
        nic: None,
        offline_bundle: Some(vec![1, 2, 3]),
        qr_uri: Some("r9enroll://secret".to_string()),
        expected_sas: Some(123456),
        required_groups: Groups::new(),
        first_user: None,
        first_password: b"join password".to_vec(),
    };
    let debug = format!("{join:?}");
    assert!(!debug.contains("join password"), "{debug}");
    assert!(!debug.contains("02020202"), "{debug}");
    assert!(!debug.contains("r9enroll://secret"), "{debug}");
    assert!(debug.contains("<redacted>") && debug.contains("<sensitive>"));
}

#[test]
fn parse_offline_invite_redacts_and_rejects_old_formats() {
    let tmp = TempRoot::new("parse");
    create(tmp.path());
    let client_seed = [0x21u8; 32];
    let beacon_seed = [0x22u8; 32];
    let inv = invite(tmp.path(), "client", &client_seed, &beacon_seed);
    let parsed = parse_offline_invite(&inv.qr_uri, &inv.bundle).unwrap();
    assert_eq!(parsed.domain, "glenda.r9");
    assert_eq!(parsed.sas_digits, inv.sas_digits);
    assert_eq!(parsed.groups, inv.groups);
    assert_eq!(parsed.uid, inv.uid);
    assert_eq!(parsed.serial, inv.serial);
    let debug = format!("{parsed:?}");
    assert!(debug.contains("<sensitive credential>"));
    assert!(!debug.contains(&hex(&fs::read(state_dir(tmp.path()).join("peers").join(format!("{}.cred", inv.node_id))).unwrap())));
    assert!(parse_offline_invite("r9enroll://v1/bad", &inv.bundle).is_err());
    assert!(parse_offline_invite("r9enroll://bad", &inv.bundle).is_err());
    let mut legacy = inv.bundle.clone();
    legacy[..5].copy_from_slice(b"R9QR1");
    assert!(parse_offline_invite(&inv.qr_uri, &legacy).is_err());
}

#[test]
fn old_persisted_state_is_rejected_without_reset() {
    let tmp = TempRoot::new("old-state");
    let root = tmp.path();
    create(root);
    let dir = state_dir(root);
    // Old versioned state fails create repair and verify.
    let state = fs::read_to_string(dir.join("state")).unwrap();
    fs::write(dir.join("state"), format!("version=1\n{state}")).unwrap();
    let error = create_domain(root, &params(), &mut FixedRandom::new(1), now_unix()).unwrap_err();
    assert!(error.contains("legacy") || error.contains("version") || error.contains("unknown"), "{error}");
    let mut ctl = FactotumCtl::new();
    let mut cpusrv = FakeCpusrv::new(true);
    assert!(verify(root, None, &mut ctl, &mut cpusrv).is_err());
    fs::write(dir.join("state"), &state).unwrap();

    // Legacy peer certificate file is rejected.
    let creds: Vec<_> = fs::read_dir(dir.join("peers"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let node = created_node(&state);
    let old_cert = dir.join("peers").join(format!("{node}.cert"));
    fs::write(&old_cert, b"legacy").unwrap();
    assert!(verify(root, None, &mut ctl, &mut cpusrv).is_err());
    fs::remove_file(&old_cert).unwrap();
    assert!(!creds.is_empty());
    // Old interim credential magic is rejected in the canonical peer slot.
    let server_cred = dir.join("peers").join(format!("{node}.cred"));
    let cred_raw = fs::read(&server_cred).unwrap();
    let mut old_cred = cred_raw.clone();
    old_cred[..8].copy_from_slice(b"R9CRED02");
    fs::write(&server_cred, &old_cred).unwrap();
    assert!(verify(root, None, &mut ctl, &mut cpusrv).is_err());
    fs::write(&server_cred, &cred_raw).unwrap();
}

fn created_node(state: &str) -> String {
    state
        .lines()
        .find_map(|line| line.strip_prefix("server_node=").map(str::to_string))
        .unwrap()
}

#[test]
fn service_specs_emit_canonical_full_width_fields_and_rexec_is_disabled_by_default() {
    const WIDE_UID: u64 = 9_007_199_254_740_993;
    let tmp = TempRoot::new("service-spec");
    let root = tmp.path();
    let mut wide = params();
    wide.first_uid = WIDE_UID;
    wide.first_password = b"wide uid secret".to_vec();
    let mut random = FixedRandom::new(0x1234_5678_9abc_def0);
    create_domain(root, &wide, &mut random, now_unix()).unwrap();
    let dir = state_dir(root);

    let state_text = fs::read_to_string(dir.join("state")).unwrap();
    assert!(state_text.contains(&format!("uid={WIDE_UID}\n")), "{state_text}");
    assert!(!state_text.contains("groups_mask="));
    let meta = meshsetup::state::StateMeta::parse(&state_text).unwrap();
    assert_eq!(meta.uid, WIDE_UID);
    assert!(meshsetup::state::StateMeta::parse(&format!("{state_text}groups_mask=0x1\n")).is_err());
    assert!(meshsetup::state::StateMeta::parse(&format!("version=1\n{state_text}")).is_err());

    let cpusrv = meshsetup::runtime::cpusrv_spec(root, None).unwrap();
    let args = cpusrv.args();
    assert_eq!(
        args,
        vec![
            "serve".to_string(),
            "addr=0.0.0.0:17010".to_string(),
            "dom=glenda.r9".to_string(),
            "service=cpu".to_string(),
            "user=glenda".to_string(),
            format!("uid={WIDE_UID}"),
            "profile=cpu".to_string(),
            "rpc=/mnt/factotum/rpc".to_string(),
            "publication=/n/dom/glenda.r9".to_string(),
            "receipt=/n/dom/glenda.r9/receipt".to_string(),
            format!("witness={}", cpusrv.witness),
            format!("node_digest={}", cpusrv.node_digest),
            "epoch_floor=1".to_string(),
        ]
    );
    assert_eq!(meshsetup::CpusrvSpec::parse_args(&args).unwrap().args(), args);
    let node = state_text
        .lines()
        .find_map(|line| line.strip_prefix("server_node="))
        .unwrap();
    let server_cred = fs::read(dir.join("peers").join(format!("{node}.cred"))).unwrap();
    let server_sign = parse_hex32_file(&dir.join("server.ed25519"));
    assert_eq!(cpusrv.node_digest, hex(&crypto::mac::blake3_hash(&server_cred)));
    assert_eq!(cpusrv.witness, hex(&DalekEd25519.pubkey_from_seed(&server_sign)));

    let rexec = meshsetup::runtime::rexec_spec(root, None).unwrap();
    assert_eq!(rexec.program, "/bin/rexexec");
    assert!(!rexec.enabled);
    assert_eq!(rexec.port, 17009);
    assert_eq!(rexec.provisioning_args().unwrap(), None);
    let rexec_args = rexec.args();
    assert_eq!(
        rexec_args,
        vec![
            "dom=glenda.r9".to_string(),
            "service=rexec".to_string(),
            "user=glenda".to_string(),
            format!("uid={WIDE_UID}"),
            "profile=cpu".to_string(),
            "rpc=/mnt/factotum/rpc".to_string(),
            "publication=/n/dom/glenda.r9".to_string(),
            "receipt=/n/dom/glenda.r9/receipt".to_string(),
            format!("witness={}", rexec.witness),
            format!("node_digest={}", rexec.node_digest),
            "epoch_floor=1".to_string(),
        ]
    );
    assert_eq!(meshsetup::cpusrv::RexecSpec::parse_args(&rexec_args).unwrap().args(), rexec_args);
    let enabled = rexec.clone().with_enabled(true);
    assert_eq!(enabled.provisioning_args().unwrap(), Some(rexec_args.clone()));
    assert!(!rexec_args.iter().any(|arg| arg.starts_with("addr=")));
    assert!(!rexec_args.iter().any(|arg| arg.starts_with("factotum_rpc=")));
    assert!(!rexec_args.iter().any(|arg| arg.starts_with("required_groups=")));
    assert!(!rexec_args.iter().any(|arg| arg.starts_with("crl=")));

    let secrets = [
        hex(&parse_hex32_file(&dir.join("ca.key"))),
        hex(&parse_hex32_file(&dir.join("dom.psk"))),
        hex(&parse_hex32_file(&dir.join("server.x25519"))),
        hex(&server_sign),
        "wide uid secret".to_string(),
    ];
    for secret in &secrets {
        for rendered in [&args.join(" "), &rexec_args.join(" "), &state_text] {
            assert!(!rendered.contains(secret), "service config leaked a secret");
        }
    }
}

#[test]
fn parse_groups_supports_canonical_names_and_ids() {
    let set = parse_groups("cpu_access,compute").unwrap();
    assert_eq!(set, default_user_groups());
    assert_eq!(format_groups(&set), "0,1");
    assert_eq!(format_groups(&parse_groups("import").unwrap()), "4");
    assert_eq!(
        parse_groups("0,64,4294967297").unwrap().iter().collect::<Vec<_>>(),
        vec![0, 64, 4294967297]
    );
    assert!(parse_groups("0x1").is_err());
    assert!(parse_groups("01").is_err());
}
