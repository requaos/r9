use super::*;
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::noise_ik::Secret;
use r9_identity_store::{Publication, Store, Witness, verify_receipt};
use r9_rbac::membership::writer::{IdSet64, Mapping, Policy, Provider, VerifiedLabels};

pub fn create(output: &Path, cache: &Path, witness: &Path) {
    fs::create_dir(output).unwrap();
    let save = |name: &str, bytes: &[u8]| fs::write(output.join(name), bytes).unwrap();
    let signing = Secret::new(random());
    let signer = Secret::new(random());
    let domain = Domain::from_name(DOMAIN);
    let key = AuthorityKey {
        issuer_id: IssuerId::new([1; 16]).unwrap(),
        kid: KeyId::new(1).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&signing),
    };
    let pin = RootPin { domain, key };
    let public = DalekEd25519.pubkey_from_seed(&signer);
    save("witness.pub", &public);
    save("root.pub", &key.ed25519_pub);
    let uid = Uid::new(WIDE).unwrap();
    let groups = IdSet64::from_sorted_unique(&[64, 65, IMPORT]).unwrap();
    let cert = |serial, subject, secret, grants: &IdSet64| {
        let fields = CertificateFields {
            reference: CertificateRef {
                domain,
                issuer_id: key.issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: key.kid,
            subject,
            static_x25519_pub: X25519.pubkey_from_secret(&secret),
            beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[76; 32]),
            valid_from: 1,
            expires: 10,
        };
        ParsedCredential::new(BundledCertificate::sign(fields, grants, &signing).unwrap(), None)
            .unwrap()
    };
    let mut granted = groups.clone();
    if std::env::var("R9_IS4_NATIVE").as_deref() == Ok("1") {
        // Force multiple auth-fid and agent transfers without expanding the local allowlist.
        let mut ids = vec![64, 65, IMPORT];
        ids.extend((1..=5000).map(|i| IMPORT + i * 32));
        granted = IdSet64::from_sorted_unique(&ids).unwrap();
        assert!(granted.encoded_len().unwrap() > 8192);
    }
    let user = cert(WIDE, Subject::User(uid), CLIENT, &granted);
    save("user.cred", &user.to_bytes().unwrap());
    let node = cert(1, Subject::Node, SERVER, &IdSet64::new()).to_bytes().unwrap();
    save("node.cred", &node);
    save("node.digest", &crypto::mac::blake3_hash(&node));
    let hex = |pin: &[u8]| pin.iter().map(|b| format!("{b:02x}")).collect::<String>();
    for (service, port, root, dial) in [
        (
            "cpu",
            17010,
            "",
            "/bin/cpu -h 127.0.0.1:17010 -u ada -k 'profile=cpu' -c echo is4-remote-cpu-ok",
        ),
        ("import", 17011, " 'root=/usr/ada'", "/bin/is4live deploy read"),
    ] {
        let listen = format!(
            "/bin/cpusrv serve 'addr=127.0.0.1:{port}' 'dom=is4.test' 'service={service}' 'user=ada' 'uid={WIDE}' 'profile={service}' 'rpc=/mnt/factotum/rpc' 'publication=/tmp/public' 'receipt=/tmp/current' 'witness={}' 'node_digest={}' 'epoch_floor=1'{root}",
            hex(&public),
            hex(&crypto::mac::blake3_hash(&node))
        );
        save(&format!("{service}-seat.rc"), format!("exec {listen}\n").as_bytes());
        let listen = format!("/bin/is4live deploy seat {service}");
        for (role, cmd) in [("server", listen.as_str()), ("client", dial)] {
            let name = format!("{service}-{role}");
            let view =
                if role == "server" { "/tmp/public /tmp/current" } else { "/is4 /is4/old.ack" };
            let config = format!(
                "{service} {role} {service} {DOMAIN} 1 {view} /is4/witness.pub /is4/node.digest\n"
            );
            save(&format!("{name}.conf"), config.as_bytes());
            if service == "import" {
                let native = format!(
                    "/bin/factotum -P /is4/{name}.conf -m /mnt && exec /bin/is4live deploy native-{role}\n"
                );
                save(&format!("native-{role}.rc"), native.as_bytes());
            }
            save(
                &format!("{name}.rc"),
                format!("/bin/factotum -P /is4/{name}.conf -m /mnt && exec {cmd}\n").as_bytes(),
            );
        }
    }
    save(
        "agent.conf",
        b"cpu server cpu is4.test 1 /is4 /tmp/current /is4/witness.pub /is4/node.digest\n",
    );
    for role in ["server", "client"] {
        let config = format!(
            "move {role} migration {DOMAIN} 1 /is4 /is4/old.ack /is4/witness.pub /is4/node.digest\n"
        );
        save(&format!("move-{role}.conf"), config.as_bytes());
    }
    let users = format!("{WIDE}:ada::\ng64:cpu_access::\ng65:migrate::\ng{IMPORT}:import::\n");
    let signature = directory::sign(&pin, 1, users.as_bytes(), &signing).unwrap();
    let labels =
        VerifiedLabels::verify_users(&pin, DOMAIN, &signature, users.as_bytes(), 1).unwrap();
    let policy = Policy {
        domain,
        sequence: 1,
        issued_epoch: 6,
        min_valid_epoch: 1,
        providers: vec![Provider {
            slot: 0,
            origin: domain,
            enabled: true,
            ceiling: groups.clone(),
        }],
        mappings: vec![Mapping { slot: 0, uid, mapped_uid: uid, projected: groups }],
        projections: vec![],
    }
    .sign(&labels, &signing, LIMITS)
    .unwrap();
    save("users.sig", &signature);
    save("users", users.as_bytes());
    save("policy", &policy);
    let old = CrlFields { seq: 1, current_epoch: 7, min_valid_epoch: 1 }
        .sign(&pin, &IdSet64::new(), &[], &signing)
        .unwrap();
    let t = now();
    let store =
        Store::create(cache, pin, LIMITS, Publication { crl: &old, published_unix: t }, t).unwrap();
    store
        .publish_pair(Pair { signature: &signature, users: users.as_bytes(), policy: &policy }, t)
        .unwrap();
    let mut independent = Witness::create(witness, &store, &signer).unwrap();
    let before = verify_receipt(independent.receipt().unwrap(), &public).unwrap();
    save("old.crl", &old);
    save("current.crl", &old);
    save("old.ack", independent.receipt().unwrap());
    let (_, next) = store
        .revoke_certificates(before.crl, &[user.leaf().fields.reference], &signing, t)
        .unwrap();
    independent.acknowledge(before, &store, &signer).unwrap();
    drop((independent, store));
    let recovered = Witness::open(witness, public, before).unwrap();
    let floor = verify_receipt(recovered.receipt().unwrap(), &public).unwrap();
    let store = Store::open(cache, &[pin], LIMITS, floor).unwrap();
    assert_eq!(store.checkpoint().unwrap(), floor);
    fs::write(witness.join("latest.ack"), recovered.receipt().unwrap()).unwrap();
    save("new.crl", &next);
}
