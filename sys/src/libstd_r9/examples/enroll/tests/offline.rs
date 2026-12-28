use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::*;
use crypto::key::{DalekEd25519, Ed25519Signer, X25519};
use crypto::mac::blake3_hash;
use domctl::hex_encode as hex;
use ds::idset64::IdSet64;
use r9_enroll::OfflineFile;
use r9term_proto::enrollment::{EnrollmentQr, QrKind};

const DOMAIN: &str = "vectors.test";
const DIAL: &str = "tcp!edge.test!17010";
const SEED: [u8; 32] = [0x42; 32];
const PENDING: [u8; 32] = [9; 32];
const UID: u64 = (1 << 53) + 1;

fn root(seed: &[u8; 32]) -> RootPin {
    RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x11; 16]).unwrap(),
            kid: KeyId::new(7).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
        },
    }
}

fn credential(subject: Subject, serial: u64, public: [u8; 32]) -> Vec<u8> {
    credential_with_beacon(subject, serial, public, DalekEd25519.pubkey_from_seed(&[0x77; 32]))
}

fn credential_with_beacon(
    subject: Subject,
    serial: u64,
    public: [u8; 32],
    beacon_pub: [u8; 32],
) -> Vec<u8> {
    let pin = root(&SEED);
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin.domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: pin.key.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: public,
        beacon_signing_pub: match subject {
            Subject::Authority(_) => [0; 32],
            Subject::Node | Subject::User(_) => beacon_pub,
        },
        subject,
    };
    let groups = IdSet64::from_sorted_unique(&[0, 64, (1 << 32) + 1]).unwrap();
    let leaf = BundledCertificate::sign(fields, &groups, &SEED).unwrap();
    ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap()
}

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("enroll-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let f = Self(dir);
        f.trust(&SEED, 0, false);
        let user = credential(Subject::User(Uid::new(UID).unwrap()), u64::MAX, PENDING);
        fs::write(f.0.join("user"), user).unwrap();
        fs::write(f.0.join("gateway"), credential(Subject::Node, 2, [10; 32])).unwrap();
        fs::create_dir(f.0.join("live")).unwrap();
        fs::write(f.0.join("live/identity"), b"previous").unwrap();
        f
    }

    fn trust(&self, seed: &[u8; 32], age: u64, revoked: bool) {
        let pin = root(seed);
        let fields = CrlFields { seq: 12, current_epoch: 5, min_valid_epoch: 1 };
        let serials = IdSet64::from_sorted_unique(&[2]).unwrap();
        let entries = [(pin.key.issuer_id, &serials)];
        let crl =
            fields.sign(&pin, &IdSet64::new(), if revoked { &entries } else { &[] }, seed).unwrap();
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() - age;
        let text = format!(
            "{DOMAIN} {} 7 {} 6 {stamp} {}\n",
            pin.key.issuer_id,
            hex(&pin.key.ed25519_pub),
            hex(&blake3_hash(&crl))
        );
        fs::write(self.0.join("trust"), text).unwrap();
        fs::write(self.0.join("crl"), crl).unwrap();
    }

    fn produce(&self, mode: &str, token: &[u8]) -> Result<(String, String), String> {
        let mut args = vec![mode.to_owned(), self.path("trust"), self.path("crl")];
        if mode == "offline" {
            args.push(self.path("user"));
        }
        args.extend([self.path("gateway"), DIAL.into()]);
        args.push(if mode == "offline" {
            self.path("bundle")
        } else {
            "tcp!enroll.test!17011".into()
        });
        let mut out = Vec::new();
        let mut status = Vec::new();
        domctl::invite::run(&args, token, &mut out, &mut status)?;
        let status = String::from_utf8(status).unwrap();
        let sas = status.trim_end().strip_prefix("domain=vectors.test sas=").unwrap();
        let uri = scan(&String::from_utf8(out).unwrap());
        assert_eq!(sas, format!("{:06}", EnrollmentQr::from_uri(&uri).unwrap().sas_digits()));
        Ok((uri, sas.to_string()))
    }

    fn path(&self, file: &str) -> String {
        self.0.join(file).to_str().unwrap().to_owned()
    }

    fn invite(&self) -> String {
        let (uri, sas) = self.produce("offline", &[]).unwrap();
        fs::write(self.0.join("scan"), uri).unwrap();
        sas
    }

    fn command(&self, pending: &[u8; 32], dest: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_enroll"));
        cmd.current_dir(&self.0)
            .args(["stage", "trust", "crl", &hex(pending), "scan", "bundle", dest])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn attempt(&self, pending: &[u8; 32], sas: &str, dest: &str) {
        let mut cmd = self.command(pending, dest).spawn().unwrap();
        writeln!(cmd.stdin.take().unwrap(), "{sas}").unwrap();
        let result = cmd.wait_with_output().unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert_eq!(fs::read(self.0.join("live/identity")).unwrap(), b"previous");
        if dest != "live" {
            assert!(!self.0.join(dest).exists());
        }
    }
}

// Recover luminance from the actual terminal output, including its quiet zone.
fn scan(text: &str) -> String {
    let rows: Vec<Vec<char>> = text
        .lines()
        .filter(|s| !s.is_empty())
        .map(|s| s.strip_prefix("  ").unwrap().chars().collect())
        .collect();
    let side = rows[0].len() * 6;
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(side, side, |x, y| {
        let dark = match rows[y / 12][x / 6] {
            '█' => true,
            '▀' => y % 12 < 6,
            '▄' => y % 12 >= 6,
            ' ' => false,
            _ => panic!("invalid QR glyph"),
        };
        if dark { 0 } else { 255 }
    });
    let grids = image.detect_grids();
    assert_eq!(grids.len(), 1);
    grids[0].decode().unwrap().1
}

#[test]
fn scan_and_stage_exact_credentials_even_if_file_replaced_during_comparison() {
    let f = Fixture::new("race");
    let sas = f.invite();
    let mut cmd = f.command(&PENDING, "new").spawn().unwrap();
    let mut prompt = String::new();
    BufReader::new(cmd.stderr.take().unwrap()).read_line(&mut prompt).unwrap();
    assert!(prompt.contains("six digits"), "{prompt}");
    fs::rename(f.0.join("bundle"), f.0.join("original")).unwrap();
    fs::write(f.0.join("bundle"), b"replacement").unwrap();
    writeln!(cmd.stdin.take().unwrap(), "{sas}").unwrap();
    let result = cmd.wait_with_output().unwrap();
    assert!(result.status.success());
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(report.contains(&format!(
        "uid={UID} issuer={} serial={} epoch=6",
        root(&SEED).key.issuer_id,
        u64::MAX
    )));
    for role in ["user", "gateway"] {
        let exact = fs::read(f.0.join(role)).unwrap();
        let digest = hex(&blake3_hash(&exact));
        assert!(report.contains(&format!("{role}={digest}")));
        assert_eq!(fs::read(f.0.join("new").join(digest)).unwrap(), exact);
    }
    assert!(f.0.join("new/ready").is_file());
    assert_eq!(fs::read_dir(f.0.join("new")).unwrap().count(), 3);
    assert_eq!(fs::read(f.0.join("live/identity")).unwrap(), b"previous");
    let retry = f.command(&PENDING, "retry").stdin(Stdio::null()).output().unwrap();
    assert!(!retry.status.success());
    assert!(!String::from_utf8_lossy(&retry.stderr).contains("six digits"));
    assert!(!f.0.join("retry").exists());
    assert!(f.0.join("new/ready").is_file());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod protected {
    use super::*;
    use crypto::key::Dh25519;
    use crypto::noise_ik as noise;
    use enroll::provision::{
        Error, PendingIdentity, Publication, PublishError, VAULT_NAME, provision,
    };
    use factotum::vault::{self, identity};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    const GATEWAY: [u8; 32] = [0x63; 32];

    struct Attempt {
        f: Fixture,
        pending: PendingIdentity,
        bytes: Vec<u8>,
        digits: String,
        selection: OfflineFile,
        cancelled: AtomicBool,
    }

    impl Attempt {
        fn stage(name: &str, serial: u64) -> Self {
            let f = Fixture::new(name);
            let gateway = credential(Subject::Node, 2, X25519.pubkey_from_secret(&GATEWAY));
            fs::write(f.0.join("gateway"), gateway).unwrap();
            let pending = PendingIdentity::generate().unwrap();
            let public = pending.public_key();
            let bytes = credential_with_beacon(
                Subject::User(Uid::new(UID).unwrap()),
                serial,
                public,
                pending.beacon_public_key(),
            );
            fs::write(f.0.join("user"), &bytes).unwrap();
            let digits = f.invite();
            let mut child = f.command(&public, "new").spawn().unwrap();
            writeln!(child.stdin.take().unwrap(), "{digits}").unwrap();
            assert!(child.wait_with_output().unwrap().status.success());
            let uri = fs::read_to_string(f.0.join("scan")).unwrap();
            let selection =
                OfflineFile::read(&uri, fs::File::open(f.0.join("bundle")).unwrap()).unwrap();
            fs::write(f.0.join("bundle"), b"replaced after selection").unwrap();
            Self { f, pending, bytes, digits, selection, cancelled: AtomicBool::new(false) }
        }

        fn destination(&self) -> PathBuf {
            let dir = self.f.0.join("protected");
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            dir
        }

        fn login(&self) -> identity::LoginVault {
            let crl = fs::read(self.f.0.join("crl")).unwrap();
            let record = fs::read_to_string(self.f.0.join("trust")).unwrap();
            let published = record.split_whitespace().nth(5).unwrap().parse().unwrap();
            identity::LoginVault::restore(DOMAIN, root(&SEED), 6, None, &crl, published).unwrap()
        }

        fn publish(
            &self,
            vault: &identity::LoginVault,
            directory: &Path,
            now_unix: u64,
        ) -> Result<(), Error> {
            let target = Publication {
                directory,
                now_unix,
                passphrase: b"synthetic",
                cancelled: &self.cancelled,
            };
            provision(
                vault,
                &self.pending,
                &self.selection,
                &self.digits,
                &self.f.0.join("new"),
                target,
            )
        }
    }

    #[test]
    fn factotum_loads_the_staged_companion_and_rechecks_revocation() {
        let a = Attempt::stage("factotum", u64::MAX);
        let pin = root(&SEED);
        let dir = a.destination();
        let path = dir.join(VAULT_NAME);
        let slot = dir.join(identity::companion_basename(&a.bytes));
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let login = a.login();
        a.publish(&login, &dir, now).unwrap();
        assert_eq!(login.verified(now).err(), Some(identity::Error::Locked));
        let first = fs::read(&path).unwrap();
        assert_eq!(vault::vault_params(&first).unwrap(), vault::DEFAULT_KDF);
        assert!(!first.windows(6).any(|w| w == b"!priv="));
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&slot).unwrap(), a.bytes);
        let meta = slot.metadata().unwrap();
        assert_eq!(meta.mode() & 0o777, 0o400);
        a.publish(&login, &dir, now).unwrap();
        assert_eq!(slot.metadata().unwrap().ino(), meta.ino());
        let second = fs::read(&path).unwrap();
        assert_ne!(first[22..38], second[22..38]);
        assert_ne!(first[38..50], second[38..50]);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        let users = format!("{UID}:alice::\ng4294967297:import::alice\n");
        let signature = directory::sign(&pin, 1, users.as_bytes(), &SEED).unwrap();
        let mut login = a.login();
        let request = identity::Unlock {
            path: &path,
            passphrase: b"synthetic",
            user: "alice",
            users: users.as_bytes(),
            signature: &signature,
            now_unix: now,
        };
        let receipt = login.unlock(request).unwrap();
        assert_eq!(receipt.uid.get(), UID);
        assert_eq!(receipt.epoch, 6);
        assert_eq!(receipt.leaf.serial.get(), u64::MAX);
        let leaf = receipt.leaf;
        let (retained, verified) = login.verified(now).unwrap();
        assert_eq!(retained, a.bytes);
        assert!(verified.grants_group(pin.domain, Gid(4294967297)));
        assert!(!verified.grants_group(pin.domain, Gid(1)));

        let revoked = IdSet64::from_sorted_unique(&[u64::MAX]).unwrap();
        let updated = CrlFields { seq: 13, current_epoch: 6, min_valid_epoch: 1 }
            .sign(&pin, &IdSet64::new(), &[(pin.key.issuer_id, &revoked)], &SEED)
            .unwrap();
        login.publish_crl(&updated, now, now).unwrap();
        assert_eq!(
            login.verified(now).err(),
            Some(identity::Error::Credential(CredentialError::RevokedCertificate(leaf)))
        );
        assert!(matches!(a.publish(&login, &dir, now), Err(Error::Intake(_))));
        assert_eq!(fs::read(&path).unwrap(), second);
    }

    #[test]
    fn provisioned_vault_dials_only_while_the_login_and_gateway_remain_current() {
        let a = Attempt::stage("dial", u64::MAX);
        let pin = root(&SEED);
        let dir = a.destination();
        let path = dir.join(VAULT_NAME);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let mut login = a.login();
        a.publish(&login, &dir, now).unwrap();
        let users = format!("{UID}:alice::\n");
        let sig = directory::sign(&pin, 1, users.as_bytes(), &SEED).unwrap();
        let unlock = || identity::Unlock {
            path: &path,
            passphrase: b"synthetic",
            user: "alice",
            users: users.as_bytes(),
            signature: &sig,
            now_unix: now,
        };
        let gateway = fs::read(a.f.0.join("gateway")).unwrap();
        let server_state = a.login();
        let (_, root, crl, epoch_floor) = server_state.enrollment_state();
        let server = noise::Server {
            local: noise::Local {
                secret: &GATEWAY,
                psk: &[9; 32],
                credential: &gateway,
                trust: noise::Trust { pin: root, crl, epoch_floor },
            },
            foreign: None,
            policy: noise::Policy { domain: pin.domain, sequence: 1, provider_slot: 0 },
        };
        let exchange = |login: &identity::LoginVault, i: u8| {
            let (pending, msg1) = login
                .begin_dial(
                    ParsedCredential::from_bytes(&gateway).unwrap(),
                    &[9; 32],
                    now,
                    noise::Secret::new([i; 32]),
                    noise::Salt::new([i; 8]),
                )
                .unwrap();
            let (reply, accepted) = server
                .respond(
                    now,
                    noise::Secret::new([i + 1; 32]),
                    noise::Secret::new([i + 2; 32]),
                    &msg1,
                    |proof| {
                        let peer = proof.peer();
                        assert_eq!(
                            peer.principal(),
                            Principal::User(pin.domain, Uid::new(UID).unwrap())
                        );
                        assert!(peer.grants_group(pin.domain, Gid(4294967297)));
                        proof.allow(
                            peer.principal(),
                            (peer.leaf().fields.reference, None),
                            0,
                            1,
                            (pin.domain, peer.granted_groups()),
                        )
                    },
                )
                .unwrap();
            assert_eq!(accepted.peer_credential(), a.bytes);
            (pending, reply, accepted)
        };
        login.unlock(unlock()).unwrap();
        let (pending, reply, accepted) = exchange(&login, 11);
        let result = pending.finish(&login, &[9; 32], now, &reply).unwrap();
        assert_eq!(*result.session_secret, *accepted.outcome.session_secret);
        assert_eq!(result.token(), accepted.outcome.token());
        let (pending, reply, _) = exchange(&login, 21);
        login.lock();
        login.unlock(unlock()).unwrap();
        assert_eq!(pending.finish(&login, &[9; 32], now, &reply).err(), Some(noise::Error::Denied));
        let (pending, reply, _) = exchange(&login, 31);
        let refs = IdSet64::from_sorted_unique(&[2]).unwrap();
        let newer = CrlFields { seq: 13, current_epoch: 6, min_valid_epoch: 1 }
            .sign(&pin, &IdSet64::new(), &[(pin.key.issuer_id, &refs)], &SEED)
            .unwrap();
        login.publish_crl(&newer, now, now).unwrap();
        assert!(matches!(
            pending.finish(&login, &[9; 32], now, &reply),
            Err(noise::Error::Credential(CredentialError::RevokedCertificate(_)))
        ));
    }

    #[test]
    fn gateway_revoked_after_stage_prevents_publication() {
        let a = Attempt::stage("gateway-revoked", 7);
        let dir = a.destination();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let mut login = a.login();
        let pin = root(&SEED);
        let revoked = IdSet64::from_sorted_unique(&[2]).unwrap();
        let crl = CrlFields { seq: 13, current_epoch: 6, min_valid_epoch: 1 }
            .sign(&pin, &IdSet64::new(), &[(pin.key.issuer_id, &revoked)], &SEED)
            .unwrap();
        login.publish_crl(&crl, now, now).unwrap();
        assert!(matches!(a.publish(&login, &dir, now), Err(Error::Intake(_))));
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    }

    #[test]
    fn failed_replacements_preserve_the_old_pair_and_resident_key() {
        let old = Attempt::stage("old", 43);
        let mut next = Attempt::stage("next", 44);
        let mut login = old.login();
        let dir = old.destination();
        let path = dir.join(VAULT_NAME);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        old.publish(&login, &dir, now).unwrap();
        let previous = fs::read(&path).unwrap();
        let users = format!("{UID}:alice::\n");
        let sig = directory::sign(&root(&SEED), 1, users.as_bytes(), &SEED).unwrap();
        let request = || identity::Unlock {
            path: &path,
            passphrase: b"synthetic",
            user: "alice",
            users: users.as_bytes(),
            signature: &sig,
            now_unix: now,
        };
        login.unlock(request()).unwrap();

        let digits = std::mem::take(&mut next.digits);
        assert!(matches!(next.publish(&login, &dir, now), Err(Error::Intake(_))));
        next.digits = digits;
        let pending = std::mem::replace(&mut next.pending, PendingIdentity::generate().unwrap());
        assert!(matches!(next.publish(&login, &dir, now), Err(Error::Intake(_))));
        next.pending = pending;
        assert!(matches!(next.publish(&login, &dir, now + 3 * 86_400), Err(Error::Intake(_))));
        next.cancelled.store(true, Ordering::Release);
        assert_eq!(next.publish(&login, &dir, now), Err(Error::Publish(PublishError::Cancelled)));
        next.cancelled.store(false, Ordering::Release);
        let digest = identity::companion_basename(&next.bytes);
        let staged = next.f.0.join("new");
        let marker = staged.join("ready");
        fs::remove_file(&marker).unwrap();
        assert!(matches!(next.publish(&login, &dir, now), Err(Error::Intake(_))));
        fs::File::create_new(&marker).unwrap();
        for role in ["user", "gateway"] {
            let bytes = fs::read(next.f.0.join(role)).unwrap();
            let file = staged.join(identity::companion_basename(&bytes));
            let mut bad = bytes.clone();
            bad[32] ^= 1;
            fs::write(&file, bad).unwrap();
            assert!(matches!(next.publish(&login, &dir, now), Err(Error::Intake(_))));
            fs::write(&file, bytes).unwrap();
        }
        let lock = fs::File::open(&dir).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(next.publish(&login, &dir, now), Err(Error::Publish(PublishError::Busy)));
        drop(lock);
        let slot = dir.join(&digest);
        assert!(!slot.exists());
        symlink(staged.join(&digest), &slot).unwrap();
        assert_eq!(next.publish(&login, &dir, now), Err(Error::Publish(PublishError::UnsafePath)));
        fs::remove_file(&slot).unwrap();
        fs::write(&slot, &old.bytes).unwrap();
        fs::set_permissions(&slot, fs::Permissions::from_mode(0o400)).unwrap();
        assert_eq!(
            next.publish(&login, &dir, now),
            Err(Error::Publish(PublishError::Refused(identity::Error::Digest)))
        );
        assert_eq!(fs::read(&slot).unwrap(), old.bytes);
        fs::remove_file(&slot).unwrap();
        assert_eq!(fs::read(&path).unwrap(), previous);
        assert_eq!(login.verified(now).unwrap().0, old.bytes);
        login.unlock(request()).unwrap();
        next.publish(&login, &dir, now).unwrap();
        assert_eq!(login.verified(now).unwrap().0, old.bytes);
        assert_eq!(fs::read(dir.join(identity::companion_basename(&old.bytes))).unwrap(), old.bytes);
        login.unlock(request()).unwrap();
        assert_eq!(login.verified(now).unwrap().0, next.bytes);
    }
}

#[test]
fn cancellation_and_failed_checks_never_replace_identity() {
    let f = Fixture::new("fail");
    let sas = f.invite();
    f.attempt(&PENDING, "", "new");
    f.attempt(&PENDING, &sas[1..], "new");
    f.attempt(&[7; 32], &sas, "new");
    f.attempt(&PENDING, &sas, "live");
    assert_eq!(fs::read_dir(f.0.join("live")).unwrap().count(), 1);
    f.trust(&[3; 32], 0, false);
    f.attempt(&PENDING, &sas, "new");
    f.trust(&SEED, 3 * 86_400, false);
    f.attempt(&PENDING, &sas, "new");
    f.trust(&SEED, 0, true);
    f.attempt(&PENDING, &sas, "new");
    fs::remove_file(f.0.join("crl")).unwrap();
    f.attempt(&PENDING, &sas, "new");
}

#[test]
fn exact_input_and_snapshot_required_before_use() {
    let f = Fixture::new("exact");
    let (uri, _) = f.produce("offline", &[]).unwrap();
    let mut bytes = fs::read(f.0.join("bundle")).unwrap();
    assert!(OfflineFile::read("r9enroll://v1/abc", &bytes[..]).is_err());
    assert!(OfflineFile::read(&uri, &bytes[..bytes.len() - 1]).is_err());
    bytes[18] ^= 1;
    assert!(OfflineFile::read(&uri, &bytes[..]).is_err());
    bytes[18] ^= 1;
    bytes.push(0);
    assert!(OfflineFile::read(&uri, &bytes[..]).is_err());
    bytes[8..12].fill(0xff);
    let mut input = &bytes[..];
    assert!(OfflineFile::read(&uri, &mut input).is_err());
    assert_eq!(input.len(), bytes.len() - 96);
    let accepted = fs::read(f.0.join("trust")).unwrap();
    f.trust(&SEED, 0, true);
    let different = fs::read(f.0.join("crl")).unwrap();
    assert!(r9_enroll::Snapshot::read(&accepted[..], &different[..]).is_err());
    fs::remove_file(f.0.join("bundle")).unwrap();
    assert!(f.produce("offline", &[]).is_err());
    assert!(!f.0.join("bundle").exists());
}

#[test]
fn rejects_stage_v2() {
    let dir = std::env::temp_dir().join(format!("r9-enroll-stage-v2-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_enroll"))
        .current_dir(&dir)
        .args(["stage-v2"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("staged "));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_old_enrollment_uris_files_and_labels() {
    for uri in [
        "r9enroll://v1/AAAA",
        "r9enroll://v2/AAAA",
        "r9enroll://v1/",
        "r9enroll://v2/",
    ] {
        assert!(EnrollmentQr::from_uri(uri).is_err(), "{uri}");
    }
    let mut old_qr = vec![0u8; 120];
    old_qr[..5].copy_from_slice(b"R9QR1");
    assert!(EnrollmentQr::from_bytes(&old_qr).is_err());
    let mut interim_qr = vec![0u8; 120];
    interim_qr[..5].copy_from_slice(b"R9QR2");
    assert!(EnrollmentQr::from_bytes(&interim_qr).is_err());
    let mut old_bundle = vec![0u8; 704];
    old_bundle[..5].copy_from_slice(b"R9EB1");
    assert!(r9term_proto::enrollment::ParsedBundle::from_bytes(&old_bundle).is_err());
    let mut interim_bundle = vec![0u8; 704];
    interim_bundle[..8].copy_from_slice(b"R9ENROL2");
    assert!(r9term_proto::enrollment::ParsedBundle::from_bytes(&interim_bundle).is_err());
    let f = Fixture::new("reject");
    let (uri, _) = f.produce("offline", &[]).unwrap();
    let bytes = fs::read(f.0.join("bundle")).unwrap();
    assert!(bytes.starts_with(b"R9ENROL\0"));
    assert!(OfflineFile::read(&uri, &bytes[..]).is_ok());
    // The QR's file digest label is canonical; an old-label digest is not accepted.
    let qr = EnrollmentQr::from_uri(&uri).unwrap();
    let scanned = qr.to_bytes();
    assert!(scanned.starts_with(b"R9QR\0"));
    let mut old_raw = scanned.to_vec();
    let digest_at = old_raw.len() - 32;
    let mut hash = crypto::mac::Blake3::new();
    hash.update(b"r9 enrollment file v2\0");
    hash.update(&bytes);
    old_raw[digest_at..].copy_from_slice(&hash.finalize());
    let old_qr = EnrollmentQr::from_bytes(&old_raw).unwrap();
    let old_uri = old_qr.to_uri();
    assert!(OfflineFile::read(&old_uri, &bytes[..]).is_err());
}

#[test]
fn ticket_is_one_symbol_and_is_rejected_by_offline_intake() {
    let f = Fixture::new("ticket");
    let token = [0xab; 32];
    let (uri, _) = f.produce("ticket", &token).unwrap();
    let qr = EnrollmentQr::from_uri(&uri).unwrap();
    let QrKind::OnlineTicket { one_time_token, gateway_x25519_pub, .. } = qr.kind() else {
        panic!()
    };
    assert_eq!(**one_time_token, token);
    assert_eq!(*gateway_x25519_pub, [10; 32]);
    assert!(!f.0.join("bundle").exists());
    assert!(OfflineFile::read(&uri, std::io::empty()).is_err());
}
