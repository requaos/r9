use super::super::{CLIENT, ClientOs, FakeClient, FakeSession, PSK, SERVER, SessionLog};
use super::*;
use crypto::mac::blake3_hash;
use crypto::noise_ik::{Dh25519, X25519};
use factotum::env::Env;
use factotum::proto::noise_ik::{Provider as AgentProvider, Resident};
use factotum::rpc::local_noise;
use meshsession::segmented::terminal;
use std::fs;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

struct Agent(Arc<Mutex<Resident>>, TestEnv);
impl Env for Agent {
    fn fill_random(&mut self, b: &mut [u8]) {
        self.1.fill_random(b);
    }
    fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
        unreachable!()
    }
    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; factotum::wire::TICKREQLEN],
    ) -> Result<[u8; 2 * factotum::wire::TICKETLEN], String> {
        unreachable!()
    }
}
impl AgentProvider for Agent {
    type Profile = Resident;
    fn select(&self, _: &str, role: SegmentRole, name: &str) -> Option<Weak<Mutex<Resident>>> {
        self.0.lock().unwrap().matches(role, name).then(|| Arc::downgrade(&self.0))
    }
    fn random(&mut self, b: &mut [u8]) -> Result<(), String> {
        self.fill_random(b);
        Ok(())
    }
}

fn with_agent<T>(
    resident: Resident,
    seed: u32,
    run: impl FnOnce(&mut CoreCtx<'_, Agent>) -> T,
) -> T {
    let mut core = Core::new(seed, &[]);
    let mut env = Agent(Arc::new(Mutex::new(resident)), TestEnv(seed));
    let mut vault = None;
    run(&mut CoreCtx {
        ring: &mut core.ring,
        owner: "glenda",
        askforkeys: false,
        sflag: false,
        legacy: false,
        debug: &mut core.debug,
        seqnum: &mut core.seq,
        log: &mut core.log,
        last_err: &mut core.err,
        env: &mut env,
        vault: &mut vault,
    })
}

fn glenda_users() -> String {
    USERS.replace("ada", "glenda").replace("g64:cpu_access", "g0:migrate::\ng64:cpu_access")
}

fn prepare(
    f: &Fixture,
    service: Service,
) -> (listener::Profile, Resident, Resident, Store, r9_identity_store::Witness) {
    prepare_with(f, service, &glenda_users(), policy())
}

fn prepare_with(
    f: &Fixture,
    service: Service,
    labels: &str,
    policy: Policy,
) -> (listener::Profile, Resident, Resident, Store, r9_identity_store::Witness) {
    prepare_custom(f, service, labels, policy, LIMITS, None)
}

fn prepare_custom(
    f: &Fixture,
    service: Service,
    labels: &str,
    policy: Policy,
    limits: PolicyLimits,
    user_credential: Option<&[u8]>,
) -> (listener::Profile, Resident, Resident, Store, r9_identity_store::Witness) {
    let path = &f.path;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let store = Store::create(
        path.join("published"),
        pin(),
        limits,
        Publication { crl: &f.crl, published_unix: now },
        now,
    )
    .unwrap();
    let image = Image::sign_with(labels, 1, policy, limits);
    store.publish_pair(image.pair(), now).unwrap();
    let signer = &[49; 32];
    let witness =
        r9_identity_store::Witness::create(&path.join("authority"), &store, signer).unwrap();
    let witness_key = DalekEd25519.pubkey_from_seed(signer);
    let receipt = path.join("current.ack");
    fs::write(&receipt, witness.receipt().unwrap()).unwrap();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin().domain,
            issuer_id: key(ROOT).issuer_id,
            serial: Serial::new(42).unwrap(),
        },
        issuer_kid: key(ROOT).kid,
        valid_from: 1,
        expires: 10,
        static_x25519_pub: X25519.pubkey_from_secret(&SERVER),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[ROOT; 32]),
        subject: Subject::Node,
    };
    let node = ParsedCredential::new(
        BundledCertificate::sign(fields, &set(&[]), &[ROOT; 32]).unwrap(),
        None,
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    let default_user;
    let user = match user_credential {
        Some(bytes) => bytes,
        None => {
            default_user =
                credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT)).to_bytes().unwrap();
            &default_user
        }
    };
    let node_digest = blake3_hash(&node);
    for (name, bytes) in [
        ("node.cred", node.as_slice()),
        ("node.digest", &node_digest),
        ("user.cred", user),
        ("witness.pub", &witness_key),
        ("current.crl", &f.crl),
        ("users.sig", &image.signature),
        ("users", image.users.as_bytes()),
        ("policy", &image.policy),
    ] {
        fs::write(path.join(name), bytes).unwrap();
    }
    let (name, kind) = match service {
        Service::Cpu => ("cpu", "cpu"),
        Service::Import => ("import", "import"),
        Service::Rexec => ("rexec", "cpu"),
    };
    let load = |role, secret: &[u8; 32]| {
        let file = path.join(format!("{role}.config"));
        let p = path.display();
        fs::write(
            &file,
            format!(
                "{name} {role} {kind} {DOM} 1 {p} {p}/current.ack {p}/witness.pub {p}/node.digest"
            ),
        )
        .unwrap();
        Resident::load(&file, [secret.as_slice(), &PSK].concat().as_slice()).unwrap()
    };
    let profile = listener::Profile {
        publication: path.clone(),
        receipt,
        witness_key,
        node_digest,
        domain: pin().domain,
        user: "glenda".into(),
        uid: Uid::new(WIDE).unwrap(),
        name: name.into(),
        service,
        export_root: (service == Service::Import).then(|| "/usr/glenda".into()),
        epoch_floor: 1,
    };
    (profile, load("client", &CLIENT), load("server", &SERVER), store, witness)
}

#[test]
fn tcp_import_serves_only_the_configured_tree_and_mapped_uid() {
    use super::super::FakeImport;
    use crate::import::{ImportOs, MountWant};
    use crypto::lane::Direction;
    use r9term_proto::mux::SealedAeadMux;
    for (tree, wrong_uid) in [("/usr/glenda", false), ("/", false), ("/usr/glenda", true)] {
        let f = Fixture::new();
        let (mut profile, client, server, _store, _witness) = prepare(&f, Service::Import);
        if wrong_uid {
            profile.uid = Uid::new(1).unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let log = Arc::new(Mutex::new(SessionLog::default()));
        let served = Arc::<Mutex<Vec<u8>>>::default();
        let mut os = FakeSession {
            exists: ["/usr/glenda".into(), "/".into()].into(),
            term: Arc::default(),
            log: log.clone(),
            note_reader: None,
            hold: None,
            served: served.clone(),
        };
        let task = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let accepted = with_agent(server, 73, |ctx| {
                profile.accept(&mut peer, local_noise(ctx, "glenda".into()))
            })?;
            let conn = crate::session::Duplex {
                r: Box::new(peer.try_clone().unwrap()),
                w: Box::new(peer),
                close: None,
            };
            accepted.start(conn, &mut os)?.shell.wait()
        });
        let mut tcp = TcpStream::connect(addr).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let channel = with_agent(client, 51, |ctx| {
            terminal::dial(
                &mut tcp,
                local_noise(ctx, "glenda".into()),
                "import",
                "/mnt/export",
                "glenda",
            )
        });
        if wrong_uid {
            assert!(channel.is_err());
            assert!(task.join().unwrap().is_err());
            assert!(log.lock().unwrap().newns.is_empty());
            continue;
        }
        let channel = channel.unwrap();
        let mux = SealedAeadMux::bootstrap(
            &channel.session_secret,
            &channel.h0,
            Direction::ClientToServer,
            Direction::ServerToClient,
            channel.msize,
            false,
        );
        let (mnt, pipe) = UnixStream::pair().unwrap();
        mnt.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _pump = crate::pump::checked_server_pump(
            mux,
            *channel.token,
            Box::new(tcp.try_clone().unwrap()),
            Box::new(tcp.try_clone().unwrap()),
            Box::new(pipe.try_clone().unwrap()),
            Box::new(pipe),
            Arc::new(|| true),
            Arc::new(|_| {}),
        );
        let mut import = FakeImport {
            client: None,
            net: UnixStream::pair().unwrap().0,
            cons: Arc::default(),
            attach_error: Arc::default(),
        };
        let mounted =
            import.mount(mnt, "/n/g", MountWant::default(), &crate::import::attach_name(tree));
        let _ = tcp.shutdown(Shutdown::Both);
        let status = task.join().unwrap();
        if tree == "/" {
            assert!(mounted.is_err() && status.is_err());
            assert!(log.lock().unwrap().exportfs.is_empty());
        } else {
            mounted.unwrap();
            status.unwrap();
            assert_eq!(*served.lock().unwrap(), b"imported");
            assert_eq!(import.cons.lock().unwrap().as_deref(), Some(b"server cons".as_slice()));
        }
    }
}

#[test]
fn destination_grant_is_single_use_and_rechecks_witness_and_live_sid() {
    use crypto::identity::login::{ParsedLogin, SessionId};
    let fixture = Fixture::new();
    let (_, client, server, store, mut witness) = prepare(&fixture, Service::Cpu);
    let sid = SessionId([41; 16]);
    let (user, block) = client.login_block(sid).unwrap();
    let live = ParsedLogin::decode(&block).unwrap().login;
    assert_eq!(live.uid.get(), WIDE);
    assert_eq!(live.leaf.serial.get(), WIDE);
    assert!(live.parent.is_some());
    let peer = X25519.pubkey_from_secret(&CLIENT);
    let mut bytes = vec![0; 80];
    bytes[..8].copy_from_slice(b"R9PSNAP\0");
    bytes[10..12].copy_from_slice(&2u16.to_le_bytes());
    bytes[16..20].copy_from_slice(&7u32.to_le_bytes());
    bytes[20..22].copy_from_slice(&1u16.to_le_bytes());
    bytes[28..32].copy_from_slice(&16u32.to_le_bytes());
    bytes[44..48].copy_from_slice(&(block.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&block);
    let never = |_: &str, _| -> Result<(), String> { panic!("unverified install") };
    assert!(server.grant_transfer(&bytes, live, peer).is_err());
    let file = fixture.path.join("server.config");
    let config = fs::read_to_string(&file).unwrap().replace("server cpu ", "server migration ");
    fs::write(&file, config).unwrap();
    let server = Resident::load(&file, [SERVER.as_slice(), &PSK].concat().as_slice()).unwrap();
    let mint = || server.grant_transfer(&bytes, live, peer).unwrap();
    assert!(client.grant_transfer(&bytes, live, peer).is_err());
    assert!(server.grant_transfer(&bytes, live, [2; 32]).is_err());
    let mut wrong = bytes.clone();
    wrong[8] = 3;
    assert!(server.grant_transfer(&wrong, live, peer).is_err());
    let mut legacy = bytes.clone();
    legacy[..8].copy_from_slice(b"R9PSNAP1");
    legacy[8] = 3;
    assert!(server.grant_transfer(&legacy, live, peer).is_err());
    let mut ticket = mint();
    let mut changed = bytes.clone();
    changed[64] ^= 1;
    assert!(ticket.install(&changed, Some(live), never).is_err());
    assert!(ticket.install(&bytes, Some(live), never).is_err());
    assert!(mint().install(&bytes, None, never).is_err());
    let mut other = live;
    other.sid = SessionId([42; 16]);
    assert!(mint().install(&bytes, Some(other), never).is_err());
    let mut ticket = mint();
    ticket
        .install(&bytes, Some(live), |name, id| {
            assert_eq!(name, user);
            assert_eq!(id, live);
            Ok(())
        })
        .unwrap();
    assert!(ticket.install(&bytes, Some(live), never).is_err());
    let mut pending = mint();
    let before = store.checkpoint().unwrap();
    let (_, list) = store
        .revoke_certificates(
            before.crl,
            &[live.parent.unwrap()],
            &[ROOT; 32],
            before.crl.published_unix,
        )
        .unwrap();
    fs::write(fixture.path.join("current.crl"), list).unwrap();
    fs::write(
        fixture.path.join("current.ack"),
        witness.acknowledge(before, &store, &[49; 32]).unwrap(),
    )
    .unwrap();
    assert!(pending.install(&bytes, Some(live), never).is_err());
    assert!(server.grant_transfer(&bytes, live, peer).is_err());
}

#[test]
fn tcp_profiles_reach_sealed_clone_and_revocation_closes_idle_call() {
    cpu_peer(None);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "run via gates/mesh/is4-clients.sh with the native peer binary"]
fn desktop_and_android_profiles_close_on_witnessed_revocation() {
    for kind in ["desktop", "android"] {
        cpu_peer(Some(kind));
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn external_peer(kind: &str, port: u16, client: Resident) -> Box<dyn FnOnce()> {
    use factotum::rpc::{FsState, rpc_read_with, rpc_write};
    use rustix::{pty, termios};
    use std::io::{Read, Write};

    // The real clients open a file; a private raw PTY carries this fixture's short RPCs.
    let master = pty::openpt(pty::OpenptFlags::RDWR | pty::OpenptFlags::NOCTTY).unwrap();
    pty::grantpt(&master).unwrap();
    pty::unlockpt(&master).unwrap();
    let path = pty::ptsname(&master, Vec::new()).unwrap().into_string().unwrap();
    let slave = fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    let mut settings = termios::tcgetattr(&slave).unwrap();
    settings.make_raw();
    termios::tcsetattr(&slave, termios::OptionalActions::Now, &settings).unwrap();
    let mut child = std::process::Command::new(std::env::var_os("R9_IS4_PEER").unwrap())
        .args([kind, &port.to_string(), DOM, &path])
        .spawn()
        .unwrap();
    let broker = std::thread::spawn(move || {
        let mut io = fs::File::from(master);
        let mut fid = FsState::new("glenda".into());
        with_agent(client, 37, |ctx| {
            let mut request = [0; 4096];
            let mut reply = [0; 4096];
            loop {
                let n = io.read(&mut request).unwrap();
                assert_ne!(n, 0);
                rpc_write(&mut fid, &request[..n]).unwrap();
                let n = rpc_read_with(
                    &mut fid,
                    ctx,
                    &mut reply,
                    Some(factotum::proto::noise_ik::start),
                )
                .unwrap();
                io.write_all(&reply[..n]).unwrap();
                if reply[..n].starts_with(b"ok part \x50\0\0\0") {
                    break;
                }
            }
        });
        (slave, io)
    });
    Box::new(move || {
        let status = child.wait().unwrap();
        assert!(status.success(), "interop peer failed: {status}");
        drop(broker.join().unwrap());
    })
}

fn cpu_peer(kind: Option<&str>) {
    let fixture = Fixture::new();
    let (profile, client, server, store, mut witness) = prepare(&fixture, Service::Cpu);
    assert!(profile.preflight("someone-else").is_err());
    profile.preflight("glenda").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (ready, waiting) = std::sync::mpsc::channel();
    let (release, go) = std::sync::mpsc::channel();
    let log = Arc::new(Mutex::new(SessionLog::default()));
    let mut os = FakeSession {
        exists: Default::default(),
        term: Arc::default(),
        log: log.clone(),
        note_reader: None,
        hold: Some(super::super::Hold { ready, go }),
        served: Arc::default(),
    };
    let task = std::thread::spawn(move || {
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let accepted = with_agent(server, 91, |ctx| {
            profile.accept(&mut peer, local_noise(ctx, "glenda".into()))
        })
        .unwrap();
        let close = peer.try_clone().unwrap();
        let conn = crate::session::Duplex {
            r: Box::new(peer.try_clone().unwrap()),
            w: Box::new(peer),
            close: Some(Arc::new(move || {
                let _ = close.shutdown(Shutdown::Both);
            })),
        };
        let mut running = accepted.start(conn, &mut os).unwrap();
        running.shell.wait().unwrap();
        running.watch.stop()
    });
    let finish: Box<dyn FnOnce()> = match kind {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Some(kind) => external_peer(kind, addr.port(), client),
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        Some(_) => unreachable!(),
        None => {
            let mut tcp = TcpStream::connect(addr).unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let channel = with_agent(client, 37, |ctx| {
                terminal::dial(
                    &mut tcp,
                    local_noise(ctx, "glenda".into()),
                    "cpu",
                    "/mnt/cpu",
                    "glenda",
                )
            })
            .unwrap();
            let term = channel
                .bootstrap()
                .finish("glenda", "reverse-aead msize=65536 cmd=rio\n", &mut tcp)
                .unwrap();
            let mut fake = FakeClient { conn: None, seen: Arc::default(), written: Arc::default() };
            let (mut r, mut w, mut export) = fake.spawn_exportfs(&[]).unwrap();
            crate::client::start_export(&mut r, &mut w, 65456).unwrap();
            let pump = crate::pump::start_client_pump(
                term,
                Box::new(tcp.try_clone().unwrap()),
                Box::new(tcp),
                r,
                w,
            );
            Box::new(move || {
                pump.inbound.join().unwrap().unwrap();
                export.kill();
            })
        }
    };
    waiting.recv_timeout(Duration::from_secs(8)).unwrap();
    let expected: &[u8] = if kind.is_some() { b"" } else { b"terminal cons" };
    assert_eq!(log.lock().unwrap().cons.as_deref(), Some(expected));
    let before = store.checkpoint().unwrap();
    let (_, bytes) = store
        .revoke_certificates(
            before.crl,
            &[credential(WIDE).leaf().fields.reference],
            &[ROOT; 32],
            before.crl.published_unix,
        )
        .unwrap();
    fs::write(fixture.path.join("current.crl"), bytes).unwrap();
    fs::write(
        fixture.path.join("current.ack"),
        witness.acknowledge(before, &store, &[49; 32]).unwrap(),
    )
    .unwrap();
    finish();
    release.send(()).unwrap();
    assert!(task.join().unwrap());
    let log = log.lock().unwrap();
    assert_eq!(log.after, Some(false));
    assert!(log.notes.contains(&(42, "hangup".into())));
    let spec = log.spec.as_ref().expect("the shell ran");
    assert_eq!(spec.argv, ["/bin/rc", "-lc", "rio"]);
    assert_eq!(spec.dir, "/usr/glenda");
    assert_eq!(
        spec.env,
        [
            ("service".into(), "cpu".into()),
            ("user".into(), "glenda".into()),
            ("home".into(), "/usr/glenda".into())
        ]
    );
    assert_eq!(log.newns, ["glenda"]);
    assert!(log.nolegacy);
}

// ---- generic rexec byte-session handoff ----

struct RawClient {
    session_secret: zeroize::Zeroizing<[u8; 32]>,
    cap_token: zeroize::Zeroizing<[u8; 32]>,
    peer_node: [u8; 16],
    transcript: [u8; 32],
}

fn raw_client_exchange(
    ctx: &mut super::super::CoreCtx<'_, Agent>,
    stream: &mut UnixStream,
    profile_name: &str,
    aname: &str,
    user: &str,
) -> Result<RawClient, String> {
    let cancel = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(5);
    let rpc = local_noise(ctx, "glenda".into());
    let (pending, msg1) = rpc.client(&terminal::profile(profile_name)?)?;
    let (msg2, transcript) =
        Exchange::new(&mut *stream, deadline, &cancel).raw_client(aname, user, &msg1)?;
    let done = pending.finish(&msg2)?;
    done.expect(Kind::ClientDone)?;
    let secret: [u8; 32] = done[..32].try_into().unwrap();
    let token: [u8; 32] = done[32..64].try_into().unwrap();
    let peer_node: [u8; 16] = done[64..80].try_into().unwrap();
    Ok(RawClient {
        session_secret: zeroize::Zeroizing::new(secret),
        cap_token: zeroize::Zeroizing::new(token),
        peer_node,
        transcript,
    })
}

fn accept_session_on(
    mut stream: UnixStream,
    profile: listener::Profile,
    server: Resident,
    account: &str,
) -> std::thread::JoinHandle<Result<crate::admission::ByteSession, String>> {
    let account = account.to_string();
    std::thread::spawn(move || {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        with_agent(server, 91, |ctx| {
            let rpc = local_noise(ctx, "glenda".into());
            let hs = crate::admission::Handshake::timeout(Duration::from_secs(5));
            profile.accept_byte_session(&mut stream, rpc, &hs, || Ok(account))
        })
    })
}

fn client_handshake(
    client: Resident,
    mut stream: UnixStream,
    profile_name: &str,
    aname: &str,
    user: &str,
) -> Result<RawClient, String> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let profile_name = profile_name.to_string();
    let aname = aname.to_string();
    let user = user.to_string();
    with_agent(client, 37, |ctx| {
        raw_client_exchange(ctx, &mut stream, &profile_name, &aname, &user)
    })
}

fn exchange(
    profile: listener::Profile,
    client: Resident,
    server: Resident,
    aname: &str,
    uname: &str,
    account: &str,
) -> (Result<crate::admission::ByteSession, String>, Result<RawClient, String>) {
    let profile_name = profile.name.clone();
    let (server_io, client_io) = UnixStream::pair().unwrap();
    let task = accept_session_on(server_io, profile, server, account);
    let client_result = client_handshake(client, client_io, &profile_name, aname, uname);
    let server_result = task.join().unwrap();
    (server_result, client_result)
}

fn update_publication(
    path: &std::path::Path,
    store: &Store,
    witness: &mut r9_identity_store::Witness,
    image: Option<&Image>,
    crl: Option<&[u8]>,
    before: r9_identity_store::Checkpoint,
) {
    if let Some(crl) = crl {
        fs::write(path.join("current.crl"), crl).unwrap();
    }
    if let Some(image) = image {
        fs::write(path.join("users.sig"), &image.signature).unwrap();
        fs::write(path.join("users"), image.users.as_bytes()).unwrap();
        fs::write(path.join("policy"), &image.policy).unwrap();
    }
    let ack = witness.acknowledge(before, store, &[49; 32]).unwrap().to_vec();
    fs::write(path.join("current.ack"), ack).unwrap();
}

#[test]
fn rexec_byte_session_admits_cpu_access_and_returns_full_identity() {
    use crypto::noise_ik::node_id_from_pubkey;
    let f = Fixture::new();
    let (profile, client, server, _store, _witness) = prepare(&f, Service::Rexec);
    profile.preflight("glenda").unwrap();
    assert!(profile.preflight("someone-else").is_err());
    let mut bad_root = profile.clone();
    bad_root.export_root = Some("/usr/glenda".into());
    assert!(bad_root.preflight("glenda").is_err());
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    let session = accepted.unwrap();
    let client = client.unwrap();
    let id = session.identity();
    assert_eq!(id.service, Service::Rexec);
    assert_eq!(id.user, "glenda");
    assert_eq!(id.origin, Principal::User(pin().domain, Uid::new(WIDE).unwrap()));
    assert_eq!(id.mapped, id.origin);
    assert_eq!(id.leaf.serial.get(), WIDE);
    assert_eq!(id.authority.unwrap().serial.get(), WIDE + 1);
    assert_eq!(id.required_gid, Gid(CPU));
    assert_eq!(id.effective_frame, frame(EFFECTIVE));
    assert_eq!(session.effective_frame(), frame(EFFECTIVE));
    assert_eq!(session.leaf(), id.leaf);
    assert_eq!(session.parent(), Some(id.authority.unwrap()));
    let peer = X25519.pubkey_from_secret(&CLIENT);
    assert_eq!(session.peer(), peer);
    assert_eq!(session.peer_node(), node_id_from_pubkey(&peer));
    assert_eq!(client.peer_node, node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER)));
    assert_eq!(*session.session_secret, *client.session_secret);
    assert_eq!(*session.cap_token, *client.cap_token);
    assert_eq!(session.transcript, client.transcript);
    assert_eq!(session.epoch, 7);
    assert_eq!(session.msize, terminal::MSIZE);
    assert!(session.guards().check());
}

#[test]
fn rexec_denies_wrong_aname_user_uid_directory_and_current_account() {
    for aname in ["cpu", "/mnt/cpu", "/mnt/rexec", "/mnt/export"] {
        let f = Fixture::new();
        let (profile, client, server, _, _) = prepare(&f, Service::Rexec);
        let (accepted, client) = exchange(profile, client, server, aname, "glenda", "glenda");
        assert!(accepted.is_err(), "aname {aname}");
        assert!(client.is_err(), "aname {aname}");
    }
    let f = Fixture::new();
    let (profile, client, server, _, _) = prepare(&f, Service::Rexec);
    let (accepted, client) = exchange(profile, client, server, "rexec", "bob", "glenda");
    assert!(accepted.is_err() && client.is_err());

    let f = Fixture::new();
    let (mut profile, client, server, _, _) = prepare(&f, Service::Rexec);
    profile.uid = Uid::new(1).unwrap();
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    assert!(accepted.is_err() && client.is_err());

    let f = Fixture::new();
    let (mut profile, client, server, _, _) = prepare(&f, Service::Rexec);
    profile.user = "bob".into();
    let (accepted, client) = exchange(profile, client, server, "rexec", "bob", "bob");
    assert!(accepted.is_err() && client.is_err());

    let f = Fixture::new();
    let (profile, client, server, _, _) = prepare(&f, Service::Rexec);
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "bob");
    assert!(accepted.is_err() && client.is_err());
}

#[test]
fn rexec_import_only_and_missing_cpu_access_are_denied_end_to_end() {
    let f = Fixture::new();
    let mut import_only = policy();
    import_only.mappings[0].projected = set(&[0, 63, IMPORT, u64::MAX]);
    let (profile, client, server, _, _) =
        prepare_with(&f, Service::Rexec, &glenda_users(), import_only);
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    assert!(accepted.is_err() && client.is_err());

    let f = Fixture::new();
    let missing = glenda_users().replace("g64:cpu_access::\n", "");
    let (profile, client, server, _, _) = prepare_with(&f, Service::Rexec, &missing, policy());
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    assert!(accepted.is_err() && client.is_err());
}

fn max_set() -> IdSet64 {
    let mut ids = Vec::with_capacity(7 * 32768 + 4044);
    for bucket in 0u64..7 {
        for i in 0u64..32768 {
            ids.push((bucket << 16) | (i * 2));
        }
    }
    for i in 0u64..4044 {
        ids.push((7u64 << 16) | (i * 2));
    }
    let set = set(&ids);
    assert_eq!(set.encoded_len().unwrap(), GROUP_LIMITS.bytes);
    set
}

fn max_credential(groups: &IdSet64) -> Vec<u8> {
    let cert = |issuer: u8, serial: u64, valid_from: u16, subject: Subject, public: [u8; 32]| {
        let beacon = match subject {
            Subject::Authority(_) => [0; 32],
            _ => DalekEd25519.pubkey_from_seed(&[issuer; 32]),
        };
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: pin().domain,
                issuer_id: key(issuer).issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: key(issuer).kid,
            valid_from,
            expires: 10,
            static_x25519_pub: public,
            beacon_signing_pub: beacon,
            subject,
        };
        BundledCertificate::sign(fields, groups, &[issuer; 32]).unwrap()
    };
    let leaf = cert(
        CA,
        WIDE,
        5,
        Subject::User(Uid::new(WIDE).unwrap()),
        X25519.pubkey_from_secret(&CLIENT),
    );
    let authority = cert(ROOT, WIDE + 1, 3, Subject::Authority(key(CA)), [8; 32]);
    ParsedCredential::new(leaf, Some(authority)).unwrap().to_bytes().unwrap()
}

fn counting_rpc<'a>(
    ctx: &'a mut super::super::CoreCtx<'_, Agent>,
    sent: Arc<AtomicUsize>,
    replies: Arc<Mutex<std::collections::BTreeMap<usize, usize>>>,
) -> meshsession::segmented::Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String> + 'a> {
    let mut state = factotum::rpc::FsState::new("glenda".into());
    meshsession::segmented::Rpc::new(
        move |request: &[u8]| {
            if request.starts_with(b"part ") {
                sent.fetch_add(1, Ordering::SeqCst);
            }
            factotum::rpc::rpc_write(&mut state, request)?;
            let mut reply = vec![0u8; 4096];
            let n = factotum::rpc::rpc_read_with(
                &mut state,
                ctx,
                &mut reply,
                Some(factotum::proto::noise_ik::start),
            )?;
            reply.truncate(n);
            if let Some(rest) = reply.strip_prefix(b"ok part ")
                && rest.len() >= 8
            {
                let total = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
                *replies.lock().unwrap().entry(total).or_insert(0) += 1;
            }
            Ok(reply)
        },
        4096,
    )
    .unwrap()
}

fn publish_pair(
    path: &std::path::Path,
    store: &Store,
    witness: &mut r9_identity_store::Witness,
    image: &Image,
    before: r9_identity_store::Checkpoint,
) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    store.publish_pair(image.pair(), now).unwrap();
    update_publication(path, store, witness, Some(image), None, before);
}

fn wait_closed(closed: &AtomicBool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if closed.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("witnessed-publication guard did not close");
}

#[test]
fn rexec_guards_close_per_packet_and_idle_on_revocation_successor_and_rollback() {
    use crate::pump::Hangup;
    use std::sync::Arc;

    // Per-packet: leaf revocation turns a guard check terminal and closes.
    let f = Fixture::new();
    let (profile, client, server, store, mut witness) = prepare(&f, Service::Rexec);
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    let session = accepted.unwrap();
    client.unwrap();
    let closed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&closed);
    let close: Hangup = Arc::new(move || flag.store(true, Ordering::SeqCst));
    let guard = session.guard(close);
    assert!(guard.check());
    let leaf = session.leaf();
    let before = store.checkpoint().unwrap();
    let (_, revoked) = store
        .revoke_certificates(before.crl, &[leaf], &[ROOT; 32], before.crl.published_unix)
        .unwrap();
    update_publication(&f.path, &store, &mut witness, None, Some(&revoked), before);
    assert!(!guard.check());
    assert!(closed.load(Ordering::SeqCst));
    assert!(!session.guards().check());

    // Per-packet: a valid successor that changes the effective binding closes.
    let f = Fixture::new();
    let (profile, client, server, store, mut witness) = prepare(&f, Service::Rexec);
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    let session = accepted.unwrap();
    client.unwrap();
    let mut changed = policy();
    changed.sequence = 2;
    changed.mappings[0].projected = set(&[0, 63, CPU]);
    let image = Image::sign(&glenda_users(), 1, changed);
    let before = store.checkpoint().unwrap();
    publish_pair(&f.path, &store, &mut witness, &image, before);
    assert!(!session.guards().check());

    // Per-packet: tampered receipt (wrong publication) closes.
    let f = Fixture::new();
    let (profile, client, server, _store, _witness) = prepare(&f, Service::Rexec);
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    let session = accepted.unwrap();
    client.unwrap();
    let mut receipt = fs::read(f.path.join("current.ack")).unwrap();
    receipt[10] ^= 1;
    fs::write(f.path.join("current.ack"), receipt).unwrap();
    assert!(!session.guards().check());

    // A harmless successor keeps the session, then restoring the old files is a rollback.
    let f = Fixture::new();
    let (profile, client, server, store, mut witness) = prepare(&f, Service::Rexec);
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    let session = accepted.unwrap();
    client.unwrap();
    let old: Vec<Vec<u8>> = ["current.ack", "current.crl", "users", "users.sig", "policy"]
        .iter()
        .map(|name| fs::read(f.path.join(name)).unwrap())
        .collect();
    let mut next = policy();
    next.sequence = 2;
    let image = Image::sign(&glenda_users(), 1, next);
    let before = store.checkpoint().unwrap();
    publish_pair(&f.path, &store, &mut witness, &image, before);
    assert!(session.guards().check());
    for (name, bytes) in
        ["current.ack", "current.crl", "users", "users.sig", "policy"].iter().zip(old)
    {
        fs::write(f.path.join(name), bytes).unwrap();
    }
    assert!(!session.guards().check());

    // Idle: revocation closes the watched channel.
    let f = Fixture::new();
    let (profile, client, server, store, mut witness) = prepare(&f, Service::Rexec);
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    let session = accepted.unwrap();
    client.unwrap();
    let closed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&closed);
    let close: Hangup = Arc::new(move || flag.store(true, Ordering::SeqCst));
    let guard = session.guard(close);
    let watch = guard.watch_every(Duration::from_millis(20));
    std::thread::sleep(Duration::from_millis(60));
    assert!(!closed.load(Ordering::SeqCst));
    let leaf = session.leaf();
    let before = store.checkpoint().unwrap();
    let (_, revoked) = store
        .revoke_certificates(before.crl, &[leaf], &[ROOT; 32], before.crl.published_unix)
        .unwrap();
    update_publication(&f.path, &store, &mut witness, None, Some(&revoked), before);
    wait_closed(&closed);
    assert!(watch.stop());

    // Idle: an identity-changing successor closes the watched channel.
    let f = Fixture::new();
    let (profile, client, server, store, mut witness) = prepare(&f, Service::Rexec);
    let (accepted, client) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    let session = accepted.unwrap();
    client.unwrap();
    let closed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&closed);
    let close: Hangup = Arc::new(move || flag.store(true, Ordering::SeqCst));
    let guard = session.guard(close);
    let watch = guard.watch_every(Duration::from_millis(20));
    std::thread::sleep(Duration::from_millis(40));
    assert!(!closed.load(Ordering::SeqCst));
    let mut changed = policy();
    changed.sequence = 2;
    changed.mappings[0].projected = set(&[0, 63, CPU]);
    let image = Image::sign(&glenda_users(), 1, changed);
    let before = store.checkpoint().unwrap();
    publish_pair(&f.path, &store, &mut witness, &image, before);
    wait_closed(&closed);
    assert!(watch.stop());
}

#[test]
fn rexec_handshake_supports_maximum_canonical_credential_fragments() {
    use std::collections::BTreeMap;
    let f = Fixture::new();
    let max = max_set();
    let credential = max_credential(&max);
    assert_eq!(credential.len(), crypto::identity::MAX_CREDENTIAL_LEN);
    let (profile, client, server, _store, _witness) =
        prepare_custom(&f, Service::Rexec, &glenda_users(), policy(), LIMITS, Some(&credential));

    let (server_io, client_io) = UnixStream::pair().unwrap();
    let server_sent = Arc::new(AtomicUsize::new(0));
    let server_replies = Arc::new(Mutex::new(BTreeMap::new()));
    let sent = Arc::clone(&server_sent);
    let replies = Arc::clone(&server_replies);
    let task = std::thread::spawn(move || {
        let mut stream = server_io;
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
        with_agent(server, 91, |ctx| {
            let rpc = counting_rpc(ctx, sent, replies);
            let hs = crate::admission::Handshake::timeout(Duration::from_secs(10));
            profile.accept_byte_session(&mut stream, rpc, &hs, || Ok("glenda".into()))
        })
    });
    let client_sent = Arc::new(AtomicUsize::new(0));
    let client_replies = Arc::new(Mutex::new(BTreeMap::new()));
    let sent = Arc::clone(&client_sent);
    let replies = Arc::clone(&client_replies);
    let mut stream = client_io;
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
    let client_result = with_agent(client, 37, |ctx| -> Result<RawClient, String> {
        let cancel = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        let rpc = counting_rpc(ctx, sent, replies);
        let (pending, msg1) = rpc.client(&terminal::profile("rexec")?)?;
        let (msg2, transcript) =
            Exchange::new(&mut stream, deadline, &cancel).raw_client("rexec", "glenda", &msg1)?;
        let done = pending.finish(&msg2)?;
        done.expect(Kind::ClientDone)?;
        let secret: [u8; 32] = done[..32].try_into().unwrap();
        let token: [u8; 32] = done[32..64].try_into().unwrap();
        let peer_node: [u8; 16] = done[64..80].try_into().unwrap();
        Ok(RawClient {
            session_secret: zeroize::Zeroizing::new(secret),
            cap_token: zeroize::Zeroizing::new(token),
            peer_node,
            transcript,
        })
    });
    let session = task.join().unwrap().unwrap();
    let client = client_result.unwrap();
    assert_eq!(session.effective_frame(), frame(&[0, CPU]).as_slice());
    assert_eq!(*session.session_secret, *client.session_secret);
    assert_eq!(session.peer(), X25519.pubkey_from_secret(&CLIENT));
    assert_eq!(server_sent.load(Ordering::SeqCst), 33);
    assert_eq!(client_sent.load(Ordering::SeqCst), 1);
    let server_replies = server_replies.lock().unwrap();
    assert_eq!(server_replies.values().sum::<usize>(), 34);
    let client_replies = client_replies.lock().unwrap();
    assert_eq!(client_replies.get(&(meshsession::segmented::MAX_MSG1 as usize)), Some(&33));
    assert_eq!(client_replies.get(&80), Some(&1));
}

#[test]
fn rexec_handshake_observes_cancellation_and_deadline_watchdog() {
    let f = Fixture::new();
    let (profile, _client, server, _store, _witness) = prepare(&f, Service::Rexec);
    let options = crate::admission::Handshake::timeout(Duration::from_secs(5));
    options.cancel.cancel();
    let (server_io, _client_io) = UnixStream::pair().unwrap();
    let result = with_agent(server, 91, |ctx| {
        let mut stream = server_io;
        let rpc = local_noise(ctx, "glenda".into());
        profile.accept_byte_session(&mut stream, rpc, &options, || Ok("glenda".into()))
    });
    assert!(result.is_err());

    let f = Fixture::new();
    let (profile, _client, server, _store, _witness) = prepare(&f, Service::Rexec);
    let expired = crate::admission::Handshake::new(
        Instant::now() - Duration::from_secs(1),
        meshsession::segmented::CancelToken::new(),
    );
    let (server_io, _client_io) = UnixStream::pair().unwrap();
    let result = with_agent(server, 91, |ctx| {
        let mut stream = server_io;
        let rpc = local_noise(ctx, "glenda".into());
        profile.accept_byte_session(&mut stream, rpc, &expired, || Ok("glenda".into()))
    });
    assert!(result.is_err());
}

#[test]
fn rexec_admission_supports_maximum_canonical_grant_and_server_done_fragments() {
    use crypto::mac::Blake3;
    use factotum::rpc::segments::Part;
    use r9_identity_store::Authorized;
    use std::collections::VecDeque;

    let f = Fixture::new();
    let max = max_set();
    let mut max_frame = vec![0; max.encoded_len().unwrap()];
    max.encode_into(&mut max_frame).unwrap();
    let credential = max_credential(&max);
    let limits = PolicyLimits {
        image_bytes: r9_rbac::MAX_IMAGE_BYTES,
        referenced_bytes: r9_rbac::MAX_REFERENCED_BYTES,
        sets: r9_rbac::CUMULATIVE_SET_LIMITS,
    };
    let mut max_policy = policy();
    max_policy.providers[0].ceiling = max.clone();
    max_policy.mappings[0].projected = max;
    let image = Image::sign_with(USERS, 1, max_policy, limits);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let store = Store::create(
        f.path.join("max-published"),
        pin(),
        limits,
        Publication { crl: &f.crl, published_unix: now },
        now,
    )
    .unwrap();
    store.publish_pair(image.pair(), now).unwrap();
    let checkpoint = store.checkpoint().unwrap();
    let pins = [pin()];
    let source = Authorized::verify(
        &pins,
        limits,
        checkpoint,
        image.pair(),
        Publication { crl: &f.crl, published_unix: now },
        now,
    )
    .unwrap();

    let parsed = ParsedCredential::from_bytes(&credential).unwrap();
    let leaf = parsed.leaf().fields;
    let mut grant = vec![0u8; 144];
    grant[..8].copy_from_slice(b"R9GRANT\0");
    grant[8..12].copy_from_slice(&((144 + max_frame.len()) as u32).to_le_bytes());
    grant[12] = 3;
    grant[14..16].copy_from_slice(&7u16.to_le_bytes());
    grant[16..32].copy_from_slice(&pin().domain.0);
    grant[32..48].copy_from_slice(key(CA).issuer_id.as_bytes());
    grant[48..56].copy_from_slice(&WIDE.to_le_bytes());
    grant[56..64].copy_from_slice(&WIDE.to_le_bytes());
    grant[64..80].copy_from_slice(&pin().domain.0);
    let mut hash = Blake3::new();
    hash.update(b"r9 mesh groups\0");
    hash.update(&pin().domain.0);
    hash.update(&max_frame);
    grant[80..112].copy_from_slice(&hash.finalize());
    grant[112..144].fill(4);
    grant.extend_from_slice(&max_frame);
    assert_eq!(grant.len(), meshsession::segmented::MAX_GRANT);
    let msg2 = Body::new(Kind::Msg2, vec![0u8; 64 + grant.len()]).unwrap();
    let mut done = Vec::new();
    done.extend_from_slice(&[3; 32]);
    done.extend_from_slice(&[4; 32]);
    done.extend_from_slice(&leaf.node_id().0);
    done.extend_from_slice(&grant);
    done.extend_from_slice(&credential);
    let done = Body::new(Kind::ServerDone, done).unwrap();
    assert_eq!(msg2.len(), meshsession::segmented::MAX_MSG2);
    assert_eq!(done.len(), meshsession::segmented::MAX_SERVER_DONE);

    let parts = |body: &Body| -> Vec<Vec<u8>> {
        let mut parts = Vec::new();
        let mut offset = 0;
        let mut out = vec![0u8; 4096];
        while offset < body.len() {
            let (len, n) = Part::Reply.encode(body, offset, &mut out).unwrap();
            parts.push(out[..len].to_vec());
            offset += n;
        }
        parts
    };
    let msg2_parts = parts(&msg2);
    let done_parts = parts(&done);
    assert_eq!((msg2_parts.len(), done_parts.len()), (17, 50));
    let mut queue = VecDeque::from([msg2_parts, done_parts].concat());
    let sent = Arc::new(AtomicUsize::new(0));
    let sent_count = Arc::clone(&sent);
    let rpc = meshsession::segmented::Rpc::new(
        move |request: &[u8]| {
            if request == b"read" {
                queue.pop_front().ok_or_else(|| "unexpected read".to_string())
            } else if request.starts_with(b"part ") {
                sent_count.fetch_add(1, Ordering::SeqCst);
                Ok(b"ok".to_vec())
            } else if request.starts_with(b"start proto=noise_ik role=server ") {
                Ok(b"ok".to_vec())
            } else {
                Err("unexpected factotum rpc".into())
            }
        },
        4096,
    )
    .unwrap();
    let msg1 = Body::new(Kind::Msg1, vec![7; meshsession::segmented::MAX_MSG1]).unwrap();
    let view = View { source: &source, witnessed: checkpoint, now_unix: now };
    let (reply, accepted) =
        respond(&msg1, rpc, "profile=rexec", &rexec_request(), || Ok(view)).unwrap();
    assert_eq!(reply.len(), meshsession::segmented::MAX_MSG2);
    assert_eq!(sent.load(Ordering::SeqCst), 33);
    let id = accepted.session.identity();
    assert_eq!(id.service, Service::Rexec);
    assert_eq!(id.user, "ada");
    assert_eq!(id.effective_frame, max_frame);
    assert_eq!(*accepted.session_secret, [3; 32]);
    assert_eq!(*accepted.cap_token, [4; 32]);
}
