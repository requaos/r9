use super::super::{CLIENT, ClientOs, FakeClient, FakeSession, PSK, SERVER, SessionLog};
use super::*;
use crypto::mac::blake3_hash;
use crypto::noise_ik::{Dh25519, X25519};
use factotum::env::Env;
use factotum::proto::noise_ik_v2::{Provider as AgentProvider, Resident};
use factotum::rpc::local_noise_v2;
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

fn prepare(
    f: &Fixture,
    service: Service,
) -> (listener::Profile, Resident, Resident, Store, r9_identity_store::Witness) {
    let path = &f.path;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let store = Store::create(
        path.join("published"),
        pin(),
        LIMITS,
        Publication { crl: &f.crl, published_unix: now },
        now,
    )
    .unwrap();
    let labels =
        USERS.replace("ada", "glenda").replace("g64:cpu_access", "g0:migrate::\ng64:cpu_access");
    let image = Image::sign(&labels, 1, policy());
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
        subject: Subject::Node,
    };
    let node = ParsedCredential::new(
        BundledCertificate::sign(fields, &set(&[]), &[ROOT; 32]).unwrap(),
        None,
    )
    .unwrap()
    .to_bytes()
    .unwrap();
    let user = credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT)).to_bytes().unwrap();
    let node_digest = blake3_hash(&node);
    for (name, bytes) in [
        ("node.cred", node.as_slice()),
        ("node.digest", &node_digest),
        ("user.cred", &user),
        ("witness.pub", &witness_key),
        ("current.crl", &f.crl),
        ("users.sig", &image.signature),
        ("users", image.users.as_bytes()),
        ("policy", &image.policy),
    ] {
        fs::write(path.join(name), bytes).unwrap();
    }
    let name = if service == Service::Cpu { "cpu" } else { "import" };
    let load = |role, secret: &[u8; 32]| {
        let file = path.join(format!("{role}.config"));
        let p = path.display();
        fs::write(
            &file,
            format!(
                "{name} {role} {name} {DOM} 1 {p} {p}/current.ack {p}/witness.pub {p}/node.digest"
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
                profile.accept(&mut peer, local_noise_v2(ctx, "glenda".into()))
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
                local_noise_v2(ctx, "glenda".into()),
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
    bytes[..8].copy_from_slice(b"R9PSNAP1");
    bytes[8] = 3;
    bytes[10] = 2;
    bytes[16] = 7;
    bytes[20] = 1;
    bytes[28] = 16;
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
    wrong[8] = 2;
    assert!(server.grant_transfer(&wrong, live, peer).is_err());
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
                    Some(factotum::proto::noise_ik_v2::start),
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
            profile.accept(&mut peer, local_noise_v2(ctx, "glenda".into()))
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
                    local_noise_v2(ctx, "glenda".into()),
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
            let mut fake = FakeClient {
                conn: None,
                seen: Arc::default(),
                written: Arc::default(),
                tree: None,
            };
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
}
