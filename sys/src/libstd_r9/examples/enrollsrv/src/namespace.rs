//! The synthetic `/mnt/enroll` 9P namespace: `claim` and `pop`.

#![forbid(unsafe_code)]

use r9_9p::{DMDIR, Fid, Handler, ORDWR, OWRITE, Qid, Result, Stat, VolatilityClass};

use crate::issue::wire::POP_LEN;
use crate::issue::Outcome;
use crate::service::EnrollmentService;
use crate::wire_bundle::CLAIM_REQ_LEN;

const ROOT_PATH: u64 = 1;
const CLAIM_PATH: u64 = 2;
const POP_PATH: u64 = 3;

/// What a fid points at.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum Node {
    /// `/mnt/enroll`.
    #[default]
    Root,
    /// `/mnt/enroll/claim`.
    Claim,
    /// `/mnt/enroll/pop`.
    Pop,
}

/// A fid's namespace state; the claim bundle stays private to the fid that
/// wrote the request.
#[derive(Clone, Debug, Default)]
pub struct Aux {
    /// Where the fid points.
    pub node: Node,
    /// The bundle produced by this fid's claim write.
    pub bundle: Option<Vec<u8>>,
}

fn root_qid() -> Qid {
    Qid::new(Qid::QTDIR, 1, ROOT_PATH)
}

fn pop_qid() -> Qid {
    Qid::new(Qid::QTFILE, 1, POP_PATH)
}

/// The 9P handler over an [`EnrollmentService`].
pub struct EnrollHandler {
    service: EnrollmentService,
}

impl EnrollHandler {
    /// Wrap the service.
    pub fn new(service: EnrollmentService) -> Self {
        Self { service }
    }

    /// The service behind the handler.
    pub fn service(&self) -> &EnrollmentService {
        &self.service
    }

    fn qid(&self, aux: &Aux) -> Qid {
        match aux.node {
            Node::Root => root_qid(),
            Node::Claim => {
                let len = aux.bundle.as_ref().map_or(0, Vec::len);
                Qid::new(Qid::QTFILE, len as u32 + 1, CLAIM_PATH)
            }
            Node::Pop => pop_qid(),
        }
    }

    fn stat_for(&self, aux: &Aux) -> Stat {
        let (name, mode, length): (&[u8], u32, i64) = match aux.node {
            Node::Root => (b"enroll", DMDIR | 0o555, 0),
            Node::Claim => (b"claim", 0o666, aux.bundle.as_ref().map_or(0, |b| b.len() as i64)),
            Node::Pop => (b"pop", 0o222, 0),
        };
        Stat {
            r#type: 0,
            dev: 0,
            qid: self.qid(aux),
            mode,
            atime: 0,
            mtime: 0,
            length,
            name: name.to_vec(),
            uid: b"enroll".to_vec(),
            gid: b"enroll".to_vec(),
            muid: b"enroll".to_vec(),
        }
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Handler for EnrollHandler {
    type Aux = Aux;

    fn name(&self) -> &str {
        "enrollsrv"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Aux::default());
        Ok(root_qid())
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        let from = fid.aux.as_ref().ok_or("unknown fid")?.node;
        let to = match (from, name) {
            (Node::Root, b"claim") => Node::Claim,
            (Node::Root, b"pop") => Node::Pop,
            (Node::Root, b"..") | (Node::Claim, b"..") | (Node::Pop, b"..") => Node::Root,
            _ => return Err("file does not exist".into()),
        };
        let aux = Aux { node: to, bundle: None };
        let qid = self.qid(&aux);
        fid.aux = Some(aux);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let node = fid.aux.as_ref().ok_or("unknown fid")?.node;
        let wants_read = mode & 3 != OWRITE;
        let wants_write = mode & 3 == OWRITE || mode & 3 == ORDWR;
        match node {
            Node::Root => {
                if wants_write {
                    return Err("permission denied".into());
                }
            }
            Node::Claim => {
                if !wants_read && !wants_write {
                    return Err("permission denied".into());
                }
            }
            Node::Pop => {
                if wants_read {
                    return Err("permission denied".into());
                }
            }
        }
        let aux = fid.aux.as_ref().ok_or("unknown fid")?;
        Ok((self.qid(aux), 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.as_ref().ok_or("unknown fid")?;
        let data: Vec<u8> = match aux.node {
            Node::Root => {
                let mut out = Vec::new();
                for node in [Node::Claim, Node::Pop] {
                    let stat = self.stat_for(&Aux { node, bundle: None });
                    let size = stat.encoded_size().ok_or("stat too large")?;
                    let start = out.len();
                    out.resize(start + size, 0);
                    stat.encode_into(&mut out[start..]).ok_or("stat too large")?;
                }
                out
            }
            Node::Claim => aux.bundle.clone().unwrap_or_default(),
            Node::Pop => return Ok(0),
        };
        let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        if offset > data.len() {
            return Err("bad offset".into());
        }
        let n = (data.len() - offset).min(buf.len());
        buf[..n].copy_from_slice(&data[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        if offset != 0 {
            return Err("bad offset".into());
        }
        let node = fid.aux.as_ref().ok_or("unknown fid")?.node;
        match node {
            Node::Claim => {
                if data.len() != CLAIM_REQ_LEN {
                    return Err(format!("claim request must be exactly {CLAIM_REQ_LEN} bytes"));
                }
                let now = now_unix();
                self.service.claim(data, now)?;
                let bundle = self.service.last_bundle().to_vec();
                if let Some(aux) = fid.aux.as_mut() {
                    aux.bundle = Some(bundle);
                }
                Ok(data.len() as u32)
            }
            Node::Pop => {
                if data.len() != POP_LEN {
                    return Err(format!("pop record must be exactly {POP_LEN} bytes"));
                }
                let now = now_unix();
                let outcome = self.service.pop(data, now)?;
                match outcome {
                    Outcome::Activated(_) | Outcome::AlreadyActive(_) => Ok(data.len() as u32),
                }
            }
            Node::Root => Err("is a directory".into()),
        }
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        Ok(self.stat_for(fid.aux.as_ref().ok_or("unknown fid")?))
    }

    fn volatility(&self, fid: &Fid<Aux>) -> VolatilityClass {
        match fid.aux.as_ref().map(|aux| aux.node) {
            Some(Node::Root) => VolatilityClass::Immutable,
            Some(Node::Claim) | Some(Node::Pop) | None => VolatilityClass::Volatile,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    use crypto::identity::{
        AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
        GROUP_LIMITS, IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid,
    };
    use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
    use crypto::mac::{Blake3, blake3_hash};
    use domctl::issue::LedgerWitness;
    use domctl::issue::r9_issuer::{Binding, Issuer, IssuerId as LedgerIssuerId};
    use ds::idset64::IdSet64;
    use r9_enroll::Snapshot;
    use r9_identity_store::{PolicyLimits, Publication, Store};
    use r9term_proto::enrollment::{EnrollmentQr, ParsedBundle, build_claim_request};

    use crate::issue::{confirmation, wire::POP_LEN};
    use crate::service::{IssuerMaterial, ServiceConfig};
    use crate::ticket_store::hex_encode;

    const DOM: &str = "lab.r9";
    const ROOT_SEED: [u8; 32] = [0x11; 32];
    const GATEWAY_SECRET: [u8; 32] = [0x31; 32];
    const DEVICE_SECRET: [u8; 32] = [0x42; 32];
    const TOKEN: [u8; 32] = [0xA5; 32];
    const NOTIFY_KEY: [u8; 32] = [0x55; 32];
    const PSK: [u8; 32] = [0x41; 32];
    const UID: u64 = 1001;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("r9-enrollsrv-ns-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pin() -> RootPin {
        RootPin {
            domain: Domain::from_name(DOM),
            key: AuthorityKey {
                issuer_id: IssuerId::new([0x11; 16]).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(&ROOT_SEED),
            },
        }
    }

    fn credential(subject: Subject, serial: u64, secret: &[u8; 32]) -> Vec<u8> {
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: pin().domain,
                issuer_id: pin().key.issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: pin().key.kid,
            valid_from: 1,
            expires: 100,
            static_x25519_pub: X25519.pubkey_from_secret(secret),
            beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x77; 32]),
            subject,
        };
        let groups = IdSet64::from_sorted_unique(&[0, 64, (1 << 32) + 1]).unwrap();
        let leaf = BundledCertificate::sign(fields, &groups, &ROOT_SEED).unwrap();
        crypto::identity::ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap()
    }

    fn ticket_id(token: &[u8; 32]) -> [u8; 16] {
        let mut hasher = Blake3::new();
        hasher.update(b"r9 invite id");
        hasher.update(token);
        let digest = hasher.finalize();
        let mut out = [0u8; 16];
        out.copy_from_slice(&digest[..16]);
        out
    }

    fn stage(dir: &Path, now: u64) {
        let id = hex_encode(&ticket_id(&TOKEN));
        let record = format!(
            "domain={DOM}\nuser=alice\nuid={UID}\nrole=user\ngroups=0,64,4294967297\nexpires_unix={}\ntoken={}\nbeacon_pub={}\ngateway_dial=tcp!10.0.0.1!564\nenroll_endpoint=tcp!10.0.0.2!5640\n",
            now + 1_000,
            hex_encode(&TOKEN),
            hex_encode(&DalekEd25519.pubkey_from_seed(&[0x77; 32])),
        );
        fs::write(dir.join(format!("{id}.ticket")), record).unwrap();
    }

    struct Fixture {
        handler: EnrollHandler,
        snapshot: Snapshot,
        gateway_pub: [u8; 32],
    }

    fn handler(dir: &Path, now: u64) -> Fixture {
        fs::create_dir_all(dir.join("invites")).unwrap();
        stage(&dir.join("invites"), now);
        let crl = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 5 }
            .sign(&pin(), &IdSet64::new(), &[], &ROOT_SEED)
            .unwrap();
        let record = format!(
            "{DOM} {} {} {} 1 {} {}\n",
            pin().key.issuer_id,
            pin().key.kid,
            domctl::hex_encode(&pin().key.ed25519_pub),
            now,
            domctl::hex_encode(&blake3_hash(&crl)),
        );
        fs::write(dir.join("trust"), &record).unwrap();
        fs::write(dir.join("crl"), &crl).unwrap();
        let snapshot = Snapshot::read(record.as_bytes(), crl.as_slice()).unwrap();
        let gateway_bytes = credential(Subject::Node, 7, &GATEWAY_SECRET);
        let gateway = ParsedCredential::from_bytes(&gateway_bytes).unwrap();
        let gateway_pub = gateway.leaf().fields.static_x25519_pub;
        let limits = PolicyLimits {
            image_bytes: 1 << 20,
            referenced_bytes: 2 << 20,
            sets: GROUP_LIMITS,
        };
        let publication = Store::create(
            dir.join("publication"),
            pin(),
            limits,
            Publication { crl: &crl, published_unix: now },
            now,
        )
        .unwrap();
        let issuer_id = LedgerIssuerId {
            domain: pin().domain.0,
            issuer_id: *pin().key.issuer_id.as_bytes(),
        };
        let binding = Binding { kid: pin().key.kid.get(), public_key: pin().key.ed25519_pub };
        let ledger_dir = dir.join("ledger");
        fs::create_dir_all(&ledger_dir).unwrap();
        let witness_dir = dir.join("witness");
        fs::create_dir_all(&witness_dir).unwrap();
        let ledger = Issuer::register(&ledger_dir, issuer_id, binding).unwrap();
        drop(ledger);
        let witness_ledger = Issuer::register(&witness_dir, issuer_id, binding).unwrap();
        let witness_cp = witness_ledger.checkpoint().unwrap();
        drop(witness_ledger);
        let witness = LedgerWitness::open(&witness_dir, witness_cp).unwrap();
        let service = EnrollmentService::new(ServiceConfig {
            trust_record: record.into_bytes(),
            crl,
            gateway,
            notify: NOTIFY_KEY,
            domain_psk: Some(PSK),
            tickets_dir: dir.join("invites"),
            owner_dir: dir.join("owner"),
            ticketbook_dir: dir.join("tickets"),
            publication,
            issuer: IssuerMaterial {
                ledger_root: dir.join("ledger"),
                signer: pin().key,
                root_seed: ROOT_SEED,
                witness,
            },
            pop_ttl_secs: 120,
            lifetime_epochs: 100,
            capacity: 4,
            create: true,
        })
        .unwrap();
        Fixture { handler: EnrollHandler::new(service), snapshot, gateway_pub }
    }

    #[test]
    fn claim_is_written_and_read_over_the_namespace() {
        let dir = scratch("claim");
        let now = now_unix();
        let Fixture { mut handler, snapshot, gateway_pub } = handler(&dir, now);
        let device_pub = X25519.pubkey_from_secret(&DEVICE_SECRET);
        let request = build_claim_request(&TOKEN, &device_pub);

        let mut fid = Fid::new(1);
        handler.attach(&mut fid, b"glenda", b"").expect("attach");
        handler.walk1(&mut fid, b"claim").expect("walk claim");
        handler.open(&mut fid, ORDWR).expect("open claim");
        handler.write(&mut fid, 0, &request).expect("write claim");

        let mut buf = vec![0u8; 264 * 1024];
        let n = handler.read(&mut fid, 0, &mut buf).expect("read bundle");
        let bundle_bytes = buf[..n].to_vec();
        assert!(bundle_bytes.starts_with(b"R9ENROL\0"));
        let bundle = ParsedBundle::from_bytes(&bundle_bytes).expect("bundle");
        let qr = EnrollmentQr::online(
            pin(),
            DOM,
            "tcp!10.0.0.1!564",
            gateway_pub,
            TOKEN,
            "tcp!10.0.0.2!5640",
        )
        .unwrap();
        let trust = snapshot.trust(&device_pub).unwrap();
        let verified = bundle.verify_online(&qr, &trust).unwrap();
        assert_eq!(verified.user().leaf().fields.subject, Subject::User(Uid::new(UID).unwrap()));
        assert!(verified.wrapped_psk().is_some());
        let epoch = verified.verified_at_epoch();
        let pop = confirmation(verified.user(), epoch, &NOTIFY_KEY).unwrap();
        let reference = verified.user().leaf().fields.reference;
        assert!(!handler.service().is_active(reference));

        let mut pop_fid = Fid::new(3);
        handler.attach(&mut pop_fid, b"glenda", b"").expect("attach");
        handler.walk1(&mut pop_fid, b"pop").expect("walk pop");
        handler.open(&mut pop_fid, OWRITE).expect("open pop");
        let mut forged = pop;
        forged[80] ^= 0xff;
        assert!(handler.write(&mut pop_fid, 0, &forged).is_err());
        assert!(!handler.service().is_active(reference));
        handler.write(&mut pop_fid, 0, &pop).expect("write pop");
        assert!(handler.service().is_active(reference));

        let mut other = Fid::new(9);
        handler.attach(&mut other, b"glenda", b"").expect("attach other");
        handler.walk1(&mut other, b"claim").expect("walk other claim");
        handler.open(&mut other, 0).expect("open other claim");
        assert_eq!(handler.read(&mut other, 0, &mut buf).expect("read other"), 0);
        assert_eq!(verified.user().leaf().fields.reference.serial.get(), 1);
    }

    #[test]
    fn legacy_pop_records_are_rejected_by_the_default_route() {
        let dir = scratch("legacy");
        let now = now_unix();
        let Fixture { mut handler, .. } = handler(&dir, now);
        let mut pop_fid = Fid::new(3);
        handler.attach(&mut pop_fid, b"glenda", b"").unwrap();
        handler.walk1(&mut pop_fid, b"pop").unwrap();
        handler.open(&mut pop_fid, OWRITE).unwrap();
        let mut old = vec![0u8; POP_LEN];
        old[..8].copy_from_slice(b"R9POP002");
        assert!(handler.write(&mut pop_fid, 0, &old).is_err());
        let old_pp = vec![0u8; 56];
        assert!(handler.write(&mut pop_fid, 0, &old_pp).is_err());
    }
}
