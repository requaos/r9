//! Host tests for `migctl` canonical descriptors, CRL checks, target
//! selection, drain planning and CLI parsing.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::beacon::{BEACON_MAX_FRAME_LEN, BEACON_MIN_FRAME_LEN, IdSet64, MeshBeacon};
use crypto::identity::{
    AuthorityKey, CrlFields, CrlState, Domain, IssuerId, KeyId, NodeId, RootPin, Serial,
    VerifiedCrl,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use migctl::cli::{Command, parse};
use migctl::discovery::{
    Health, Peer, ProcessEntry, SelectorPolicy, drain_candidates, load_peers, load_verified_crl,
    parse_descriptor, parse_status, plan_drain, req_groups_hex, root_pin_from_ctl, scan_proc,
    select_target,
};
use port::migration_wire::{PROC_SEC_NOSWAP, PROC_SEC_PRIVATE};

const NOW: u64 = 1_800_000_000;
const ROOT_SEED: [u8; 32] = [0x22; 32];
const DOM: &str = "mesh";
const GOLDEN_REQ_GROUPS_HEX: &str = "52394944534554006e00000000000000040000000000000007000000000000000000000001000000000000000300080000003f0040000020010000000100000000000000000002000100000020000100000000000000000002000100ffffffff01000000ffff000000000200ffff";

fn issuer(byte: u8) -> IssuerId {
    IssuerId::new([byte; 16]).unwrap()
}

fn node_id(byte: u8) -> NodeId {
    NodeId([byte; 16])
}

fn node_hex(byte: u8) -> String {
    node_id(byte).to_string()
}

fn root_pin() -> RootPin {
    RootPin {
        domain: Domain::from_name(DOM),
        key: AuthorityKey {
            issuer_id: issuer(0x11),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&ROOT_SEED),
        },
    }
}

fn group_set(ids: &[u64]) -> IdSet64 {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() { IdSet64::new() } else { IdSet64::from_sorted_unique(&ids).unwrap() }
}

fn crl_state_at(revoked: &[(IssuerId, &[u64])], published_unix: u64, now_unix: u64) -> CrlState {
    let sets: Vec<(IssuerId, IdSet64)> =
        revoked.iter().map(|(id, serials)| (*id, group_set(serials))).collect();
    let entries: Vec<(IssuerId, &IdSet64)> = sets.iter().map(|(id, set)| (*id, set)).collect();
    let fields = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 5 };
    let raw = fields.sign(&root_pin(), &IdSet64::new(), &entries, &ROOT_SEED).unwrap();
    let verified = VerifiedCrl::verify(&raw, &root_pin(), published_unix).unwrap();
    let mut state = CrlState::default();
    state.publish(verified, now_unix).unwrap();
    state
}

fn fresh_crl_state(revoked: &[(IssuerId, &[u64])]) -> CrlState {
    crl_state_at(revoked, NOW - 60, NOW)
}

fn peer(
    node: u8,
    arch: &str,
    ram_free_mb: u64,
    groups: &[u64],
    health: Health,
    latency_ms: u32,
    serial: u64,
) -> Peer {
    Peer {
        node: node_id(node),
        domain: root_pin().domain,
        issuer: issuer(0x11),
        serial: Serial::new(serial).unwrap(),
        parent_issuer: None,
        parent_serial: None,
        req_groups: group_set(groups),
        arch: arch.to_string(),
        ram_free_mb,
        health,
        latency_ms,
        venus: false,
        vm: false,
        revoked: false,
    }
}

fn policy_with_crl(local_arch: &str, groups: &[u64], crl: CrlState, now: u64) -> SelectorPolicy {
    let mut policy = SelectorPolicy::new(local_arch);
    policy.local_groups = group_set(groups);
    policy.set_crl(crl, now);
    policy
}

fn descriptor_for(
    node: &str,
    domain: &str,
    issuer: &str,
    serial: &str,
    req_groups: &str,
) -> String {
    format!(
        "node={node}\ndomain={domain}\nissuer={issuer}\nserial={serial}\nreq_groups={req_groups}\narch=x86_64\nram_free_mb=1024\nvenus=1\nvm=0\n"
    )
}

fn tempdir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("migctl-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn selector_filters_arch_health_revocation_headroom_and_full_width_groups() {
    let crl = fresh_crl_state(&[(issuer(0x11), &[9])]);
    let peers = vec![
        peer(0xaa, "x86_64", 2048, &[8], Health::Healthy, 30, 1),
        peer(0xbb, "x86_64", 4096, &[8], Health::Unhealthy, 5, 2),
        peer(0xcc, "aarch64", 8192, &[8], Health::Healthy, 2, 3),
        peer(0xdd, "x86_64", 4096, &[8], Health::Healthy, 40, 4),
        peer(0xee, "x86_64", 4096, &[8], Health::Healthy, 10, 9),
        peer(0xff, "x86_64", 16, &[8], Health::Healthy, 1, 6),
        peer(0x99, "x86_64", 4096, &[1], Health::Healthy, 1, 7),
    ];
    let mut policy = policy_with_crl("x86_64", &[8], crl, NOW);
    policy.min_ram_free_mb = 256;

    let selected = select_target(&peers, &policy).expect("a target");
    assert_eq!(selected.node_hex(), node_hex(0xdd), "highest RAM, then lowest latency");
    assert_eq!(selected.ram_free_mb, 4096);
    assert_eq!(selected.latency_ms, 40);

    policy.min_ram_free_mb = 4096;
    assert_eq!(select_target(&peers, &policy).unwrap().node_hex(), node_hex(0xdd));

    policy.local_groups = group_set(&[16]);
    assert!(select_target(&peers, &policy).is_none());

    // A missing or stale CRL never selects a target.
    let stale = policy_with_crl("x86_64", &[8], fresh_crl_state(&[]), NOW + 3 * 86_400);
    assert!(select_target(&peers, &stale).is_none());
    assert!(select_target(&peers, &SelectorPolicy::new("x86_64")).is_none());
}

#[test]
fn full_width_group_subset_uses_boundary_gids_in_both_directions() {
    let wide = [0u64, 63, 64, 8192, (1 << 53) + 1, (1 << 32) + 1, u64::MAX];
    let crl = fresh_crl_state(&[]);
    let required_peer = peer(0x21, "x86_64", 1024, &wide, Health::Healthy, 1, 10);
    let empty_peer = peer(0x22, "x86_64", 512, &[], Health::Healthy, 1, 11);
    let subset_peer = peer(0x23, "x86_64", 1024, &[0, u64::MAX], Health::Healthy, 1, 12);
    let superset_peer = peer(0x24, "x86_64", 1024, &[64, (1 << 53) + 1], Health::Healthy, 1, 13);
    let peers = [required_peer, empty_peer, subset_peer, superset_peer];

    let all = policy_with_crl("x86_64", &wide, crl_state_at(&[], NOW - 60, NOW), NOW);
    assert_eq!(select_target(&peers, &all).unwrap().node_hex(), node_hex(0x21));

    let missing_max = policy_with_crl(
        "x86_64",
        &[0, 63, 8192, (1 << 53) + 1, (1 << 32) + 1],
        crl_state_at(&[], NOW - 60, NOW),
        NOW,
    );
    assert_eq!(select_target(&peers, &missing_max).unwrap().node_hex(), node_hex(0x22));

    let can_meet_superset = policy_with_crl(
        "x86_64",
        &[(1 << 32) + 1, u64::MAX, 0],
        crl_state_at(&[], NOW - 60, NOW),
        NOW,
    );
    assert_eq!(
        select_target(&peers, &can_meet_superset).unwrap().node_hex(),
        node_hex(0x23),
        "only the empty and subset requirements pass"
    );

    let short = policy_with_crl("x86_64", &[64], crl_state_at(&[], NOW - 60, NOW), NOW);
    assert_eq!(
        select_target(&peers, &short).unwrap().node_hex(),
        node_hex(0x22),
        "superset requirement must not pass with a partial local set"
    );
    let _ = crl;
}

#[test]
fn eligibility_checks_full_leaf_and_parent_references_across_issuers_and_domains() {
    let local = issuer(0x11);
    let other = issuer(0x44);
    let mut direct = peer(0x31, "x86_64", 2048, &[8], Health::Healthy, 5, 42);
    let mut delegated = peer(0x32, "x86_64", 4096, &[8], Health::Healthy, 5, 7);
    delegated.issuer = other;
    delegated.parent_issuer = Some(local);
    delegated.parent_serial = Some(Serial::new(9).unwrap());

    let peer_list = [direct.clone(), delegated.clone()];
    let revoke_leaf = policy_with_crl("x86_64", &[8], fresh_crl_state(&[(local, &[42])]), NOW);
    assert_eq!(select_target(&peer_list, &revoke_leaf).unwrap().node_hex(), node_hex(0x32));

    let revoke_parent = policy_with_crl("x86_64", &[8], fresh_crl_state(&[(local, &[9])]), NOW);
    assert_eq!(
        select_target(&peer_list, &revoke_parent).unwrap().node_hex(),
        node_hex(0x31),
        "revoked parent reference excludes the delegated peer"
    );

    let equal_serial_other_issuer =
        policy_with_crl("x86_64", &[8], fresh_crl_state(&[(other, &[9])]), NOW);
    assert_eq_selected(&peer_list, &equal_serial_other_issuer, 0x32);

    let wrong_domain = Domain([0x55; 16]);
    direct.domain = wrong_domain;
    let mut wrong = delegated.clone();
    wrong.domain = wrong_domain;
    let peers = [direct, wrong];
    let clean = policy_with_crl("x86_64", &[8], fresh_crl_state(&[]), NOW);
    assert!(select_target(&peers, &clean).is_none(), "CRL domain mismatch is not eligible");
}

fn assert_eq_selected(peers: &[Peer], policy: &SelectorPolicy, node: u8) {
    assert_eq!(select_target(peers, policy).unwrap().node_hex(), node_hex(node));
}

#[test]
fn descriptor_and_status_parsers_read_canonical_full_width_attributes() {
    let node = node_hex(0xab);
    let domain = root_pin().domain.to_string();
    let issuer_hex = issuer(0x33).to_string();
    let parent_issuer_hex = issuer(0x11).to_string();
    let groups = group_set(&[0, 64, (1 << 53) + 1, u64::MAX]);
    let groups_hex = req_groups_hex(&groups).unwrap();
    assert!(groups_hex.starts_with("5239494453455400"), "canonical R9IDSET\\0 magic");
    let text = format!(
        "node={node},domain={domain},issuer={issuer_hex},serial=4294967338,parent_issuer={parent_issuer_hex},parent_serial=18446744073709551615,arch=x86-64,ram_free_mb=1536,venus=1,vm=1,req_groups={groups_hex},cred={},endpoint=169.254.9.2!564,status=healthy\n",
        "00".repeat(32)
    );
    let parsed = parse_descriptor(&node, &text).expect("canonical descriptor");
    assert_eq!(parsed.node, node_id(0xab));
    assert_eq!(parsed.domain, root_pin().domain);
    assert_eq!(parsed.issuer, issuer(0x33));
    assert_eq!(parsed.serial.get(), 4_294_967_338);
    assert_eq!(parsed.parent_issuer, Some(issuer(0x11)));
    assert_eq!(parsed.parent_serial.unwrap().get(), u64::MAX);
    assert_eq!(parsed.arch, "x86_64");
    assert_eq!(parsed.ram_free_mb, 1536);
    assert!(parsed.venus);
    assert!(parsed.vm);
    assert_eq!(parsed.req_groups.iter().collect::<Vec<_>>(), groups.iter().collect::<Vec<_>>());
    assert_eq!(req_groups_hex(&parsed.req_groups).unwrap(), groups_hex);

    assert_eq!(parse_status("healthy latency_ms=17\n"), (Health::Healthy, 17));
    assert_eq!(parse_status("unhealthy\n"), (Health::Unhealthy, 0));
    assert_eq!(parse_status("dead\n"), (Health::Dead, 0));
    assert_eq!(parse_status("healthy,latency=3"), (Health::Healthy, 3));
}

#[test]
fn descriptor_round_trips_the_canonical_beacon_golden_req_groups_frame() {
    let node = node_hex(0x5a);
    let domain = root_pin().domain.to_string();
    let issuer_hex = issuer(0x7c).to_string();
    let text = descriptor_for(&node, &domain, &issuer_hex, "4294967338", GOLDEN_REQ_GROUPS_HEX);
    let parsed = parse_descriptor(&node, &text).expect("golden descriptor");
    assert_eq!(
        parsed.req_groups.iter().collect::<Vec<_>>(),
        vec![0, 63, 64, 8192, (1 << 32) + 1, (1 << 53) + 1, u64::MAX]
    );
    assert_eq!(req_groups_hex(&parsed.req_groups).unwrap(), GOLDEN_REQ_GROUPS_HEX);
    assert!(parsed.req_groups.contains(0));
    assert!(parsed.req_groups.contains(u64::MAX));
}

#[test]
fn gate_fixture_descriptors_and_golden_beacon_frame_are_canonical() {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../gates/mesh/discovery-fixtures");
    let golden_groups =
        fs::read_to_string(fixtures.join("golden-req-groups.hex")).unwrap().trim().to_string();
    let mig = fixtures.join("mig");
    let status = fixtures.join("srv");
    let mut peers = Vec::new();
    for entry in fs::read_dir(&mig).unwrap() {
        let path = entry.unwrap().path();
        let node_hex = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = fs::read_to_string(&path).unwrap();
        let parsed = parse_descriptor(&node_hex, &text).expect("canonical gate descriptor");
        assert_eq!(req_groups_hex(&parsed.req_groups).unwrap(), golden_groups);
        let status_text =
            fs::read_to_string(status.join(format!("{node_hex}_cpu_mig.status"))).unwrap();
        let (health, latency) = parse_status(&status_text);
        assert_eq!(health, Health::Healthy);
        assert!(latency > 0);
        peers.push((parsed, health, latency));
    }
    assert_eq!(peers.len(), 2);
    assert!(peers.iter().any(|(peer, _, _)| peer.serial.get() == 1));
    assert!(peers.iter().any(|(peer, _, _)| peer.serial.get() == 2));

    let signer: [u8; 32] =
        hex_decode(&fs::read_to_string(fixtures.join("golden-signer.hex")).unwrap().trim())
            .try_into()
            .unwrap();
    let wire = hex_decode(&fs::read_to_string(fixtures.join("golden-beacon.hex")).unwrap().trim());
    assert!((BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&wire.len()));
    let beacon = MeshBeacon::decode_wire(&wire).expect("canonical golden beacon");
    assert!(beacon.verify(&signer));
    let tbs = hex_decode(&fs::read_to_string(fixtures.join("golden-tbs.hex")).unwrap().trim());
    assert_eq!(beacon.encode_tbs().unwrap(), tbs);
    assert_eq!(
        hex_encode(&tbs),
        fs::read_to_string(fixtures.join("golden-tbs.hex")).unwrap().trim()
    );
    let _ = peers;
}

#[test]
fn descriptor_rejects_legacy_fields_masks_and_noncanonical_sets() {
    let node = node_hex(0xab);
    let domain = root_pin().domain.to_string();
    let issuer_hex = issuer(0xab).to_string();
    let groups_hex = req_groups_hex(&group_set(&[0xab])).unwrap();
    assert!(groups_hex.bytes().any(|b| b.is_ascii_hexdigit() && !b.is_ascii_digit()));
    let base = descriptor_for(&node, &domain, &issuer_hex, "42", &groups_hex);
    assert!(parse_descriptor(&node, &base).is_ok());

    for (label, text) in [
        ("groups_mask", format!("{base}groups_mask=0x4\n")),
        ("req_group", format!("{base}req_group=8\n")),
        ("groups", format!("{base}groups=8\n")),
        ("cert_serial", format!("{base}cert_serial=42\n")),
        (
            "old descriptor",
            "arch=x86_64,ram_free_mb=1536,venus=1,vm=1,req_group=0x0008,serial=42".to_string(),
        ),
    ] {
        assert!(parse_descriptor(&node, &text).is_err(), "{label} must be rejected");
    }

    assert!(parse_descriptor(&node_hex(0x62), &base).is_err(), "node= must match filename");
    for key in ["node", "domain", "issuer", "serial", "req_groups"] {
        let text = base
            .lines()
            .filter(|line| !line.starts_with(&format!("{key}=")))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(parse_descriptor(&node, &text).is_err(), "missing {key}= must reject");
    }

    let serials = ["0", "042", "0x2a", "4294967296x", "18446744073709551616", "-1"];
    for serial in serials {
        let text = descriptor_for(&node, &domain, &issuer_hex, serial, &groups_hex);
        assert!(parse_descriptor(&node, &text).is_err(), "serial={serial} must reject");
    }
    let full_serial = descriptor_for(&node, &domain, &issuer_hex, "4294967338", &groups_hex);
    assert_eq!(parse_descriptor(&node, &full_serial).unwrap().serial.get(), 4_294_967_338);
    assert_eq!(
        parse_descriptor(
            &node,
            &descriptor_for(&node, &domain, &issuer_hex, "18446744073709551615", &groups_hex)
        )
        .unwrap()
        .serial
        .get(),
        u64::MAX
    );

    for (label, value) in [
        ("uppercase domain", domain.to_uppercase()),
        ("short domain", domain[..30].to_string()),
        ("zero domain", "0".repeat(32)),
    ] {
        let text = descriptor_for(&node, &value, &issuer_hex, "42", &groups_hex);
        assert!(parse_descriptor(&node, &text).is_err(), "{label} must reject");
    }
    for (label, value) in [
        ("uppercase issuer", issuer_hex.to_uppercase()),
        ("short issuer", issuer_hex[..30].to_string()),
        ("zero issuer", "0".repeat(32)),
    ] {
        let text = descriptor_for(&node, &domain, &value, "42", &groups_hex);
        assert!(parse_descriptor(&node, &text).is_err(), "{label} must reject");
    }
    let zero_node = "0".repeat(32);
    let text = descriptor_for(&zero_node, &domain, &issuer_hex, "42", &groups_hex);
    assert!(parse_descriptor(&zero_node, &text).is_err(), "zero node must reject");

    let uppercase_node = node.to_uppercase();
    let text = descriptor_for(&uppercase_node, &domain, &issuer_hex, "42", &groups_hex);
    assert!(parse_descriptor(&uppercase_node, &text).is_err(), "uppercase node must reject");

    let partial_parent = format!("{base}parent_issuer={issuer_hex}\n");
    assert!(parse_descriptor(&node, &partial_parent).is_err());
    let partial_parent = format!("{base}parent_serial=9\n");
    assert!(parse_descriptor(&node, &partial_parent).is_err());

    let duplicate = format!("{base}serial=43\n");
    assert!(parse_descriptor(&node, &duplicate).is_err());

    for (label, value) in [
        ("uppercase hex", groups_hex.to_uppercase()),
        ("odd hex", format!("{groups_hex}0")),
        ("nonhex", "zz".to_string()),
        ("empty", String::new()),
        ("old magic", {
            let mut frame = hex_decode(&groups_hex);
            frame[..8].copy_from_slice(b"R9IDSET1");
            hex_encode(&frame)
        }),
        ("truncated", groups_hex[..groups_hex.len() - 2].to_string()),
    ] {
        let text = descriptor_for(&node, &domain, &issuer_hex, "42", &value);
        assert!(parse_descriptor(&node, &text).is_err(), "req_groups {label} must reject");
    }

    let mut too_big_ids = Vec::new();
    for high in 1..=53u64 {
        too_big_ids.push(high << 32);
    }
    let too_big = IdSet64::from_sorted_unique(&too_big_ids).unwrap();
    let len = too_big.encoded_len().unwrap();
    let mut frame = vec![0u8; len];
    too_big.encode_into(&mut frame).unwrap();
    let text = descriptor_for(&node, &domain, &issuer_hex, "42", &hex_encode(&frame));
    assert!(parse_descriptor(&node, &text).is_err(), "oversized req_groups must reject");
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_decode(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

#[test]
fn load_peers_reads_canonical_descriptors_status_and_fresh_crl() {
    let root = tempdir("load");
    let discovery = root.join("services").join("cpu").join("mig");
    let status_dir = root.join("srv");
    fs::create_dir_all(&discovery).unwrap();
    fs::create_dir_all(&status_dir).unwrap();
    let domain = root_pin().domain.to_string();
    let issuer_hex = issuer(0x11).to_string();
    let groups_hex = req_groups_hex(&group_set(&[8])).unwrap();

    let entries = [
        (0xaa, "x86_64", 512, "1", None, "healthy latency_ms=20\n"),
        (0xbb, "x86_64", 4096, "2", None, "unhealthy\n"),
        (0xcc, "aarch64", 8192, "3", Some(("9", 0x11u8)), "healthy latency_ms=5\n"),
        (0xdd, "x86_64", 1024, "4", None, "healthy latency_ms=10\n"),
    ];
    for (node, arch, ram, serial, parent, status) in entries {
        let node_str = node_hex(node);
        let mut text = format!(
            "node={node_str}\ndomain={domain}\nissuer={issuer_hex}\nserial={serial}\nreq_groups={groups_hex}\narch={arch}\nram_free_mb={ram}\nvenus=1\nvm=1\n"
        );
        if let Some((parent_serial, parent_issuer)) = parent {
            text.push_str(&format!(
                "parent_issuer={}\nparent_serial={parent_serial}\n",
                issuer(parent_issuer)
            ));
        }
        fs::write(discovery.join(&node_str), text).unwrap();
        fs::write(status_dir.join(format!("{node_str}_cpu_mig.status")), status).unwrap();
    }
    // Legacy descriptor files are ignored, never converted.
    fs::write(
        discovery.join(node_hex(0xef)),
        "arch=x86_64,ram_free_mb=4096,serial=5,req_group=0x8\n",
    )
    .unwrap();

    let crl = fresh_crl_state(&[(issuer(0x11), &[1, 9])]);
    let peers = load_peers(&discovery, &status_dir, &crl, NOW).unwrap();
    assert_eq!(peers.len(), 4, "legacy descriptor was ignored");
    let aa = peers.iter().find(|p| p.node == node_id(0xaa)).unwrap();
    assert!(aa.revoked, "leaf serial 1 is revoked");
    assert_eq!(aa.health, Health::Healthy);
    assert_eq!(aa.latency_ms, 20);
    let cc = peers.iter().find(|p| p.node == node_id(0xcc)).unwrap();
    assert!(cc.revoked, "delegated parent reference is revoked");
    let bb = peers.iter().find(|p| p.node == node_id(0xbb)).unwrap();
    assert_eq!(bb.health, Health::Unhealthy);
    let dd = peers.iter().find(|p| p.node == node_id(0xdd)).unwrap();
    assert!(!dd.revoked);

    let mut policy = policy_with_crl("x86_64", &[8], crl, NOW);
    policy.min_ram_free_mb = 256;
    let selected = select_target(&peers, &policy).expect("dd is the only healthy x86_64");
    assert_eq!(selected.node_hex(), node_hex(0xdd));

    // Stale CRL refuses loading and selection.
    assert!(load_peers(&discovery, &status_dir, &fresh_crl_state(&[]), NOW + 3 * 86_400).is_err());
    assert!(load_peers(&discovery, &status_dir, &CrlState::default(), NOW).is_err());
    fs::remove_dir_all(&root).ok();
}

#[test]
fn root_pin_and_crl_loader_fail_closed_on_missing_or_legacy_files() {
    let pin = root_pin();
    let pub_hex: String =
        DalekEd25519.pubkey_from_seed(&ROOT_SEED).iter().map(|b| format!("{b:02x}")).collect();
    let line = format!(
        "# comment\nkey proto=mesh_ca dom={DOM} issuer={} kid=1 epoch=1 pub={pub_hex}\n",
        issuer(0x11)
    );
    assert_eq!(root_pin_from_ctl(&line, DOM).unwrap(), pin);
    assert!(
        root_pin_from_ctl(&format!("key proto=mesh_ca dom={DOM} kid=1 pub={pub_hex}\n"), DOM)
            .is_err()
    );
    assert!(root_pin_from_ctl(&format!("{line}{line}"), DOM).is_err());
    assert!(root_pin_from_ctl(&line.replace("dom=mesh", "dom=other"), DOM).is_err());
    assert!(root_pin_from_ctl(&line.replace(&pub_hex, &"0".repeat(64)), DOM).is_err());
    assert!(root_pin_from_ctl(&line.replace(&pub_hex, &pub_hex.to_uppercase()), DOM).is_err());

    let dir = tempdir("crl");
    let missing = dir.join("missing.roar");
    assert!(load_verified_crl(&missing, &pin, NOW).is_err());

    let legacy = dir.join("legacy.roar");
    fs::write(&legacy, b"R9CR").unwrap();
    assert!(load_verified_crl(&legacy, &pin, NOW).is_err());

    let valid_bytes = {
        // Re-sign directly to also exercise freshness through the file path.
        let fields = CrlFields { seq: 7, min_valid_epoch: 1, current_epoch: 5 };
        let bytes = fields.sign(&pin, &IdSet64::new(), &[], &ROOT_SEED).unwrap();
        assert!(fresh_crl_state(&[]).fresh(NOW).is_ok());
        bytes
    };
    let valid = dir.join("revoked.roar");
    fs::write(&valid, &valid_bytes).unwrap();
    let wall = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let loaded = load_verified_crl(&valid, &pin, wall).unwrap();
    assert!(loaded.fresh(wall).is_ok());
    assert!(load_verified_crl(&valid, &pin, wall + 3 * 86_400).is_err());
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn drain_skips_factotum_private_noswap_and_foreign_arch() {
    let crl = fresh_crl_state(&[]);
    let peers = vec![
        peer(0xaa, "x86_64", 2048, &[8], Health::Healthy, 30, 1),
        peer(0xbb, "aarch64", 4096, &[8], Health::Healthy, 2, 2),
        peer(0xcc, "x86_64", 512, &[8], Health::Healthy, 5, 3),
    ];
    let mut policy = policy_with_crl("x86_64", &[8], crl, NOW);
    policy.min_ram_free_mb = 256;
    let processes = vec![
        ProcessEntry { pid: 10, sec_flags: 0, arch: Some("x86_64".into()) },
        ProcessEntry {
            pid: 1,
            sec_flags: PROC_SEC_PRIVATE | PROC_SEC_NOSWAP,
            arch: Some("x86_64".into()),
        },
        ProcessEntry { pid: 2, sec_flags: PROC_SEC_NOSWAP, arch: None },
        ProcessEntry { pid: 13, sec_flags: 0, arch: Some("aarch64".into()) },
        ProcessEntry { pid: 14, sec_flags: 0, arch: None },
    ];
    assert_eq!(drain_candidates(&processes, "x86_64"), vec![10, 14]);
    let plan = plan_drain(&peers, &policy, &processes, None).expect("drain plan");
    assert_eq!(plan.target.node_hex(), node_hex(0xaa));
    assert_eq!(plan.pids, vec![10, 14]);
    let explicit = plan_drain(&peers, &policy, &processes, Some(&node_hex(0xcc))).unwrap();
    assert_eq!(explicit.target.node_hex(), node_hex(0xcc));
    assert!(plan_drain(&peers, &policy, &processes, Some(&node_hex(0xbb))).is_err());
}

#[test]
fn scan_proc_reads_sec_flags_and_skips_unreadable_ctl() {
    let root = tempdir("proc");
    for (pid, ctl) in [
        ("10", Some("sec_flags=0x0\narch=x86_64\n")),
        ("1", Some("sec_flags=0x0c\narch=x86_64\n")),
        ("2", None),
    ] {
        let dir = root.join(pid);
        fs::create_dir_all(&dir).unwrap();
        if let Some(text) = ctl {
            fs::write(dir.join("ctl"), text).unwrap();
        }
    }
    let processes = scan_proc(&root).unwrap();
    assert_eq!(processes.len(), 2, "pid 2 has no readable ctl");
    assert_eq!(drain_candidates(&processes, "x86_64"), vec![10]);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn control_writes_requests_and_reads_status() {
    let root = tempdir("ctl");
    fs::write(root.join("status"), "sid=1 state=Committed rounds=2\n").unwrap();
    assert!(migctl::control_status(&root).unwrap().contains("state=Committed"));
    migctl::request_migrate(&root, 42, "aa").unwrap();
    migctl::request_drain(&root, "aa", &[10, 14]).unwrap();
    let log = fs::read_to_string(root.join("ctl")).unwrap();
    assert_eq!(
        log,
        "migrate pid=42 target=aa\n\
         drain target=aa\n\
         migrate pid=10 target=aa\n\
         migrate pid=14 target=aa\n"
    );
    assert_eq!(
        migctl::control::filter_session("sid=1 state=Committed\nsid=2 state=Staging\n", "2"),
        "sid=2 state=Staging\n"
    );
    fs::remove_dir_all(&root).ok();
}

#[test]
fn cli_parses_migrate_move_drain_status_and_full_width_groups() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        parse(&args(&["migrate", "42", "aa"])).unwrap().command,
        Command::Migrate { pid: 42, target: "aa".into() }
    );
    assert_eq!(
        parse(&args(&["move", "7", "--to", "auto"])).unwrap().command,
        Command::Move { pid: 7, target: "auto".into() }
    );
    let cli = parse(&args(&["drain", "--target", "aa", "--dry-run"])).unwrap();
    assert_eq!(cli.command, Command::Drain { target: Some("aa".into()), dry_run: true });
    assert_eq!(cli.options.target.as_deref(), Some("aa"));
    assert_eq!(
        parse(&args(&["status", "3"])).unwrap().command,
        Command::Status { sid: Some("3".into()) }
    );
    let cli = parse(&args(&[
        "drain",
        "--group",
        "0",
        "--group",
        "63",
        "--group",
        "64",
        "--group",
        "18446744073709551615",
        "--keys",
        "/tmp/keys",
        "--revoked",
        "/tmp/revoked.roar",
    ]))
    .unwrap();
    assert_eq!(cli.options.groups, vec![0, 63, 64, u64::MAX]);
    assert_eq!(cli.options.keys.as_deref(), Some("/tmp/keys"));
    assert_eq!(cli.options.revoked.as_deref(), Some("/tmp/revoked.roar"));
    for bad in [
        &["drain", "--groups", "0x4"][..],
        &["drain", "--group", "0x4"][..],
        &["drain", "--group", "01"][..],
        &["drain", "--group", "-1"][..],
        &["drain", "--group", "18446744073709551616"][..],
        &["drain", "--group"][..],
    ] {
        assert!(parse(&args(bad)).is_err(), "{bad:?} must be rejected");
    }
    assert!(parse(&args(&["wat"])).is_err());
    assert!(parse(&args(&["drain", "--bogus"])).is_err());
}

#[test]
fn cli_help_lists_group_and_keys_without_mask_flag() {
    let out =
        std::process::Command::new(env!("CARGO_BIN_EXE_migctl")).arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("--group <decimal GID>"), "{text}");
    assert!(text.contains("--keys <path>"), "{text}");
    assert!(!text.contains("--groups"), "{text}");
}

#[test]
fn move_to_ip_port_targets_the_live_migration_path() {
    assert!(migctl::control::is_live_endpoint("169.254.9.2:564"));
    assert!(migctl::control::is_live_endpoint("127.0.0.1:564"));
    assert!(!migctl::control::is_live_endpoint("aabbccddeeff00112233445566778899"));
    assert!(!migctl::control::is_live_endpoint("auto"));
    let args = migctl::control::live_migrate_args(42, "169.254.9.2:564");
    assert_eq!(args, vec!["--migrate", "42", "--to", "169.254.9.2:564"]);
    let cli = parse(&[
        "move".to_string(),
        "42".to_string(),
        "--to".to_string(),
        "169.254.9.2:564".to_string(),
    ])
    .unwrap();
    assert_eq!(cli.command, Command::Move { pid: 42, target: "169.254.9.2:564".into() });
}

#[test]
fn fail_closed_crl_sec_flags_serial_overflow_and_ctl_injection() {
    let dir = tempdir("failclosed");
    let missing = dir.join("missing.roar");
    assert!(load_verified_crl(&missing, &root_pin(), NOW).is_err(), "missing CRL must fail closed");

    // Full-width u64 serials are accepted; old narrow/mask keys are rejected.
    let node = node_hex(0xaa);
    let domain = root_pin().domain.to_string();
    let issuer_hex = issuer(0x33).to_string();
    let groups_hex = req_groups_hex(&group_set(&[8])).unwrap();
    let full = descriptor_for(&node, &domain, &issuer_hex, "4294967297", &groups_hex);
    assert_eq!(parse_descriptor(&node, &full).unwrap().serial.get(), 4_294_967_297);
    assert!(
        parse_descriptor(
            &node,
            &descriptor_for(&node, &domain, &issuer_hex, "42", &groups_hex)
                .replace("req_groups=", "cert_serial=42\nreq_groups=")
        )
        .is_err()
    );

    // scan_proc must fail closed on missing or malformed sec_flags (never default to 0).
    let proc_root = dir.join("proc");
    for (pid, ctl) in [
        ("10", "sec_flags=0x0\narch=x86_64\n"),
        ("11", "arch=x86_64\n"),
        ("12", "sec_flags=notanumber\narch=x86_64\n"),
        ("13", "sec_flags=0x100000000\narch=x86_64\n"),
    ] {
        let dir = proc_root.join(pid);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ctl"), ctl).unwrap();
    }
    let scanned = scan_proc(&proc_root).unwrap();
    assert_eq!(scanned.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![10]);

    // request_migrate and request_drain must reject newline/whitespace injection in target.
    assert!(migctl::request_migrate(&dir, 42, "aa\ndrain target=bb").is_err());
    assert!(migctl::request_drain(&dir, "aa bb", &[10]).is_err());
    assert!(migctl::request_migrate(&dir, 42, "").is_err());

    fs::remove_dir_all(&dir).ok();
}
