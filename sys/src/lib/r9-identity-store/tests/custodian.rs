#![cfg(feature = "host")]

use crypto::cert::{DalekEd25519, Ed25519Signer};
use crypto::identity::{
    AuthorityKey, CrlFields, Domain, GROUP_LIMITS, IssuerId, KeyId, RootPin, Uid, directory,
};
use r9_identity_store::{PolicyLimits, verify_receipt};
use r9_rbac::membership::writer::{IdSet64, Mapping, Policy, Provider, VerifiedLabels};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn operator_advances_only_with_an_independent_signer_and_exact_predecessor() {
    let path = std::env::temp_dir().join(format!("r9-witness-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let signing = &[55; 32];
    let witness = &[77; 32];
    let cert = |seed| DalekEd25519.pubkey_from_seed(seed);
    let hex = |bytes: [u8; 32]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let domain = Domain::from_name("local.test");
    let root = RootPin {
        domain,
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: cert(signing),
        },
    };
    let users = b"4294967297:ada::\ng64:import::\n";
    let signature = directory::sign(&root, 1, users, signing).unwrap();
    let labels = VerifiedLabels::verify_users(&root, "local.test", &signature, users, 1).unwrap();
    let group = IdSet64::from_sorted_unique(&[64]).unwrap();
    let uid = Uid::new(4294967297).unwrap();
    let policy = Policy {
        domain,
        sequence: 1,
        issued_epoch: 2,
        min_valid_epoch: 1,
        providers: vec![Provider {
            slot: 0,
            origin: domain,
            enabled: true,
            ceiling: group.clone(),
        }],
        mappings: vec![Mapping { slot: 0, uid, mapped_uid: uid, projected: group }],
        projections: vec![],
    };
    fs::write(path.join("users"), users).unwrap();
    fs::write(path.join("users.sig"), signature).unwrap();
    fs::write(
        path.join("policy"),
        policy
            .sign(
                &labels,
                signing,
                PolicyLimits { image_bytes: 8192, referenced_bytes: 8192, sets: GROUP_LIMITS },
            )
            .unwrap(),
    )
    .unwrap();
    fs::write(
        path.join("trusted"),
        format!(
            "local.test {} 1 {} {}",
            root.key.issuer_id,
            hex(cert(signing)),
            hex(cert(witness))
        ),
    )
    .unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs().to_string();
    let run = |mode: &str, seed: &[u8; 32], seq| {
        let list = CrlFields { seq, min_valid_epoch: 1, current_epoch: 2 }
            .sign(&root, &IdSet64::new(), &[], signing)
            .unwrap();
        fs::write(path.join("current.crl"), list).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_r9-witness"));
        cmd.current_dir(&path).args([mode, "trusted", "cache", "custody", ".", &now]);
        if mode == "advance" {
            cmd.arg("prior");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(seed).unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.success(), !result.stdout.is_empty());
        result.stdout
    };
    assert!(run("init", signing, 1).is_empty());
    let first = run("init", witness, 1);
    let old = verify_receipt(&first, &cert(witness)).unwrap();
    fs::write(path.join("prior"), first).unwrap();
    let next = run("advance", witness, 2);
    let new = verify_receipt(&next, &cert(witness)).unwrap();
    new.check_successor(old).unwrap();
    assert_eq!(new.crl.fields.seq, 2);
    assert!(run("advance", witness, 3).is_empty());
    let recovered = Command::new(env!("CARGO_BIN_EXE_r9-witness"))
        .current_dir(&path)
        .args(["export", &hex(cert(witness)), "custody", "prior"])
        .output()
        .unwrap();
    assert_eq!(recovered.stdout, next);
    fs::write(path.join("prior"), &next).unwrap();
    assert!(run("advance", witness, 1).is_empty());
    fs::remove_dir_all(path).unwrap();
}
