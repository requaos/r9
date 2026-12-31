use super::*;
use crate::keyring::KeyRing;
use crate::rpc::{LogBuf, local_noise};
use crate::wire::{TICKETLEN, TICKREQLEN};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::*;
use crypto::noise_ik::{Dh25519, X25519};
use ds::idset64::{IdSet64, Limits};
use r9_rbac::membership::{PolicyLimits, writer};
use std::cell::Cell;
use std::sync::Arc;

const DOMAIN: &str = "vectors.test";
const ROOT: [u8; 32] = [1; 32];
const SUB: [u8; 32] = [2; 32];
const CLIENT: [u8; 32] = [3; 32];
const SERVER: [u8; 32] = [4; 32];
const PSK: [u8; 32] = [5; 32];
const NOW: u64 = 1_000_000;
const SEQ: u64 = (1 << 53) + 1;
const PARAMS: &str = "profile=import";
const USERS: &[u8] = b"9007199254740993:alice::\ng64:import::alice\n";
const LIMITS: PolicyLimits = PolicyLimits {
    image_bytes: 140_000,
    referenced_bytes: 140_000,
    sets: Limits { bytes: 131_072, ..GROUP_LIMITS },
};

fn key(seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([seed[0]; 16]).unwrap(),
        kid: KeyId::new(7).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

struct State {
    pin: RootPin,
    crl: CrlState,
    client: Vec<u8>,
    server: Vec<u8>,
    labels: writer::VerifiedLabels<'static>,
    image: Vec<u8>,
    now: u64,
    count: Cell<usize>,
}

impl State {
    fn new(maximum: bool) -> Arc<Mutex<Self>> {
        let domain = Domain::from_name(DOMAIN);
        let pin = RootPin { domain, key: key(&ROOT) };
        let uid = Uid::new(SEQ).unwrap();
        let ids = if maximum {
            (0..7 * 65536 + 8088).step_by(2).collect::<Vec<_>>()
        } else {
            vec![0, 64, 4294967297, u64::MAX]
        };
        let groups = IdSet64::from_sorted_unique(&ids).unwrap();
        let issue = |seed, secret, subject, serial, groups| {
            let issuer = key(seed);
            let fields = CertificateFields {
                reference: CertificateRef {
                    domain,
                    issuer_id: issuer.issuer_id,
                    serial: Serial::new(serial).unwrap(),
                },
                issuer_kid: issuer.kid,
                valid_from: 2,
                expires: 8,
                static_x25519_pub: X25519.pubkey_from_secret(secret),
                beacon_signing_pub: match subject {
                    Subject::Authority(_) => [0; 32],
                    _ => DalekEd25519.pubkey_from_seed(&[6; 32]),
                },
                subject,
            };
            BundledCertificate::sign(fields, groups, seed).unwrap()
        };
        let leaf = issue(&SUB, &CLIENT, Subject::User(uid), u64::MAX, &groups);
        let parent = issue(&ROOT, &[9; 32], Subject::Authority(key(&SUB)), u64::MAX, &groups);
        let node = issue(&ROOT, &SERVER, Subject::Node, 2, &IdSet64::new());
        let client = ParsedCredential::new(leaf, Some(parent)).unwrap().to_bytes().unwrap();
        let server = ParsedCredential::new(node, None).unwrap().to_bytes().unwrap();
        let fields = CrlFields { seq: SEQ, current_epoch: 5, min_valid_epoch: 2 };
        let list = fields.sign(&pin, &IdSet64::new(), &[], &ROOT).unwrap();
        let crl = CrlState::restore(VerifiedCrl::verify(&list, &pin, NOW).unwrap());
        let signature = directory::sign(&pin, SEQ, USERS, &ROOT).unwrap();
        let labels =
            writer::VerifiedLabels::verify_users(&pin, DOMAIN, &signature, USERS, SEQ).unwrap();
        let policy = writer::Policy {
            domain,
            sequence: SEQ,
            issued_epoch: 5,
            min_valid_epoch: 2,
            providers: vec![writer::Provider {
                slot: 0,
                origin: domain,
                enabled: true,
                ceiling: groups.clone(),
            }],
            mappings: vec![writer::Mapping { slot: 0, uid, mapped_uid: uid, projected: groups }],
            projections: vec![],
        };
        let image = policy.sign(&labels, &ROOT, LIMITS).unwrap();
        Arc::new(Mutex::new(Self {
            pin,
            crl,
            client,
            server,
            labels,
            image,
            now: NOW,
            count: Cell::new(0),
        }))
    }

    fn local<'a>(&'a self, secret: &'a [u8; 32], credential: &'a [u8]) -> noise_ik::Local<'a> {
        let trust = noise_ik::Trust { pin: &self.pin, crl: &self.crl, epoch_floor: 5 };
        noise_ik::Local { secret, psk: &PSK, credential, trust }
    }
}

impl Profile for State {
    fn now_unix(&self) -> u64 {
        self.now
    }

    fn local_node_id(&self) -> Result<[u8; 16], String> {
        Ok(crypto::mac::node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER)))
    }

    fn client(&self) -> Option<Client<'_>> {
        Some(Client {
            local: self.local(&CLIENT, &self.client),
            server_pin: X25519.pubkey_from_secret(&SERVER),
            policy_domain: self.pin.domain,
        })
    }

    fn server(&self) -> Option<Server<'_>> {
        Some(Server {
            local: self.local(&SERVER, &self.server),
            foreign: None,
            policy: noise_ik::Policy { domain: self.pin.domain, sequence: SEQ, provider_slot: 0 },
        })
    }

    fn authorize<'a>(&self, request: Request<'a>) -> Result<Decision<'a>, Error> {
        self.count.set(self.count.get() + 1);
        let policy = self
            .labels
            .verify_policy(&self.image, request.server_epoch(), SEQ, LIMITS)
            .map_err(|_| Error::Denied)?;
        let result = policy
            .resolve(request.policy().provider_slot, request.peer())
            .map_err(|_| Error::Denied)?;
        if !result.allows_import(self.pin.domain) {
            return Err(Error::Denied);
        }
        request.allow(
            result.origin(),
            result.certificates(),
            result.provider_slot(),
            result.policy_sequence(),
            result.effective(),
        )
    }
}

struct Synthetic(Arc<Mutex<State>>, u8);

impl Env for Synthetic {
    fn fill_random(&mut self, _: &mut [u8]) {
        unreachable!()
    }
    fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
        unreachable!()
    }
    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        unreachable!()
    }
}

impl Provider for Synthetic {
    type Profile = State;
    fn select(&self, user: &str, _: SegmentRole, name: &str) -> Option<Weak<Mutex<State>>> {
        (user == "owner" && name == "import").then(|| Arc::downgrade(&self.0))
    }
    fn random(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        self.1 += 1;
        bytes.fill(self.1);
        Ok(())
    }
}

fn with_ctx<T>(
    state: &Arc<Mutex<State>>,
    call: impl FnOnce(&mut CoreCtx<'_, Synthetic>) -> T,
) -> T {
    let mut vault = None;
    call(&mut CoreCtx {
        ring: &mut KeyRing::new(),
        owner: "owner",
        askforkeys: false,
        sflag: false,
        legacy: false,
        debug: &mut false,
        seqnum: &mut 0,
        log: &mut LogBuf::new(),
        last_err: &mut String::new(),
        env: &mut Synthetic(state.clone(), 20),
        vault: &mut vault,
    })
}

#[test]
fn local_rpc_rechecks_client_and_denies_bad_policy_or_selector() {
    let state = State::new(false);
    with_ctx(&state, |ctx| {
        for params in
            ["profile=import need=user", "profile=other", "login=console", "profile=../import"]
        {
            assert!(local_noise(ctx, "owner".into()).client(params).is_err());
        }
        assert!(local_noise(ctx, "other".into()).client(PARAMS).is_err());
        let (pending, msg1) = local_noise(ctx, "owner".into()).client(PARAMS).unwrap();
        let msg2 = with_ctx(&state, |server| {
            server.env.1 = 50;
            let (reply, _) = local_noise(server, "owner".into()).server(PARAMS, &msg1).unwrap();
            state.lock().unwrap().image[128] ^= 1;
            assert!(local_noise(server, "owner".into()).server(PARAMS, &msg1).is_err());
            reply
        });
        state.lock().unwrap().now += 200_000;
        assert!(pending.finish(&msg2).is_err());
    });
    assert_eq!(state.lock().unwrap().count.get(), 2);
}

#[test]
fn server_reacquires_current_state_at_finish_and_does_not_keep_logout_alive() {
    let state = State::new(false);
    let (msg1, first, second) = with_ctx(&state, |ctx| {
        let Protocol::Client { msg1, .. } =
            start(ctx, "owner", SegmentRole::Client, PARAMS).unwrap()
        else {
            unreachable!()
        };
        let mut server = || {
            let Protocol::Server(finish) =
                start(ctx, "owner", SegmentRole::Server, PARAMS).unwrap()
            else {
                unreachable!()
            };
            finish
        };
        (msg1, server(), server())
    });
    state.lock().unwrap().now += 200_000;
    assert!(first(&msg1).is_err());
    assert_eq!(state.lock().unwrap().count.get(), 0);
    state.lock().unwrap().now = NOW;
    drop(state);
    assert!(second(&msg1).is_err());
}

#[cfg(unix)]
#[test]
fn maximum_signed_policy_roundtrip_through_two_factotum_fids_and_meshsession() {
    use crate::fs::{FactotumConfig, FactotumFs};
    use meshsession::segmented::{Exchange, fid_rpc, server_done};
    use r9_9p::{ORDWR, client::Client as NineP, serve};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::AtomicBool;
    use std::thread;
    use std::time::{Duration, Instant};

    const MSIZE: u32 = 8192;
    const TIMEOUT: Duration = Duration::from_secs(15);
    static CANCEL: AtomicBool = AtomicBool::new(false);
    let pair = || {
        let (a, b) = UnixStream::pair().unwrap();
        for s in [&a, &b] {
            s.set_read_timeout(Some(TIMEOUT)).unwrap();
            s.set_write_timeout(Some(TIMEOUT)).unwrap();
        }
        (a, b)
    };
    let state = State::new(true);
    let open = |seed| {
        let (a, mut b) = pair();
        let env = Synthetic(state.clone(), seed);
        let task = thread::spawn(move || {
            let mut fs = FactotumFs::new(FactotumConfig::new("owner"), env).with_noise();
            serve(&mut b, &mut fs).unwrap();
        });
        let mut client = NineP::new(a);
        assert_eq!(client.version(MSIZE, "9P2000").unwrap(), MSIZE);
        client.attach(1, "owner", "").unwrap();
        client.walk(1, 2, &["factotum", "rpc"]).unwrap();
        client.open(2, ORDWR).unwrap();
        (client, task)
    };
    let (mut dial, first) = open(20);
    let (mut serve, second) = open(40);
    let (a, b) = pair();
    let deadline = Instant::now() + TIMEOUT;
    let responder = thread::spawn(move || {
        let result = Exchange::new(b, deadline, &CANCEL)
            .raw_server(|aname, uname, msg1| {
                assert_eq!((aname, uname), ("export", "alice"));
                fid_rpc(&mut serve, 2, MSIZE, 0)?.server(PARAMS, msg1)
            })
            .unwrap();
        serve.clunk(2).unwrap();
        result
    });
    let (pending, msg1) = fid_rpc(&mut dial, 2, MSIZE, 0).unwrap().client(PARAMS).unwrap();
    let (msg2, hash) =
        Exchange::new(a, deadline, &CANCEL).raw_client("export", "alice", &msg1).unwrap();
    let client = pending.finish(&msg2).unwrap();
    let (server, server_hash) = responder.join().unwrap();
    assert_eq!(hash, server_hash);
    assert_eq!((msg1.len(), msg2.len(), server.len(), client.len()), (131744, 65744, 197360, 80));
    let result = server_done(&server).unwrap();
    assert_eq!(client[..64], result.shared[..64]);
    assert_eq!(
        client[64..],
        crypto::noise_ik::node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER))
    );
    assert_eq!(
        result.shared[64..],
        crypto::noise_ik::node_id_from_pubkey(&X25519.pubkey_from_secret(&CLIENT))
    );
    let state = state.lock().unwrap();
    assert_eq!(state.count.get(), 1);
    assert_eq!(result.credential, state.client);
    let parsed = ParsedCredential::from_bytes(result.credential).unwrap();
    let peer = parsed
        .verify(&state.pin, &X25519.pubkey_from_secret(&CLIENT), 5, &state.crl.fresh(NOW).unwrap())
        .unwrap();
    let grant = noise_ik::Grant::check(result.grant, &peer, state.pin.domain).unwrap();
    assert_eq!(grant.token, &client[32..64]);
    assert!(grant.effective.contains(64));
    assert_eq!(grant.effective.len(), peer.granted_groups().len());
    drop(state);
    dial.clunk(2).unwrap();
    drop(dial);
    first.join().unwrap();
    second.join().unwrap();
}
