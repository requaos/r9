//! Isolated IS-4 guest gate. Only synthetic principals; not installed in ordinary images.
#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use cpusrv::admission::{Accepted, FileWatch, Live, Request, Service};
use crypto::identity::*;
use crypto::noise_ik::{self as noise, Dh25519, X25519};
use r9_identity_store::{Pair, PolicyLimits, RECEIPT_LEN};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "r9")]
mod deploy;
#[cfg(not(target_os = "r9"))]
mod provision;

const DOMAIN: &str = "is4.test";
const WIDE: u64 = 9_007_199_254_740_993;
const IMPORT: u64 = 4_294_967_297;
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 8192, referenced_bytes: 4096, sets: GROUP_LIMITS };
const SERVER: [u8; 32] = [71; 32];
const CLIENT: [u8; 32] = [72; 32];
const PSK: [u8; 32] = [73; 32];

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    fs::File::open("/dev/urandom").unwrap().read_exact(&mut bytes).unwrap();
    bytes
}

fn receive(channel: &Path, key: &[u8; 32]) {
    let mut receipt = [0; RECEIPT_LEN];
    for chunk in receipt.chunks_mut(32) {
        println!("is4live: receipt chunk");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        let hex = line.trim_end();
        assert!(hex.is_ascii() && hex.len() == 2 * chunk.len());
        for (i, b) in chunk.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
        }
    }
    let checkpoint = r9_identity_store::verify_receipt(&receipt, key).unwrap();
    assert_eq!(checkpoint.crl.fields.seq, 2);
    fs::write(channel, receipt).unwrap();
}

struct Endpoint {
    pin: RootPin,
    client: Vec<u8>,
    server: Vec<u8>,
    list: CrlState,
}

impl Endpoint {
    fn login(&self, live: &mut Live<'_, FileWatch>, service: Service) -> Result<Accepted, String> {
        let trust = noise::Trust { pin: &self.pin, crl: &self.list, epoch_floor: 1 };
        let client = noise::Client {
            local: noise::Local { secret: &CLIENT, psk: &PSK, credential: &self.client, trust },
            server_pin: X25519.pubkey_from_secret(&SERVER),
            policy_domain: self.pin.domain,
        };
        let server = noise::Server {
            local: noise::Local { secret: &SERVER, psk: &PSK, credential: &self.server, trust },
            foreign: None,
            policy: noise::Policy { domain: self.pin.domain, sequence: 1, provider_slot: 0 },
        };
        let req = Request {
            domain: self.pin.domain,
            min_valid_epoch: 1,
            server_epoch: 7,
            service,
            claimed_user: "ada",
        };
        let (pending, first) = client
            .start(now(), noise::Secret::new(random()), noise::Salt::new(random()))
            .map_err(|_| "client start failed")?;
        let (reply, accepted) = live.respond(
            &server,
            &req,
            noise::Secret::new(random()),
            noise::Secret::new(random()),
            &first,
        )?;
        let done = pending.finish(&client, now(), &reply).map_err(|_| "client finish failed")?;
        assert_eq!(
            accepted.session.identity().origin,
            Principal::User(self.pin.domain, Uid::new(WIDE).unwrap())
        );
        assert!(
            *done.session_secret == *accepted.session_secret
                && done.token() == &*accepted.cap_token
        );
        Ok(accepted)
    }
}

fn worker() {
    let mut data = [0; 2];
    let mut input = std::io::stdin().lock();
    input.read_exact(&mut data).unwrap();
    assert_eq!(&data, b"ok");
    let mut output = std::io::stdout().lock();
    output.write_all(&data).unwrap();
    output.flush().unwrap();
    assert_eq!(input.read(&mut [0]).unwrap(), 0);
}

#[cfg(target_os = "r9")]
fn launch() {
    // Command creates a new name group; mount the agent and exec the listener in that group.
    fs::write("/tmp/current", fs::read("/is4/old.ack").unwrap()).unwrap();
    let mut child = Command::new("/bin/rc")
        .args(["-c", "/arm64/bin/factotum -P /is4/agent.conf -m /mnt && exec /arm64/bin/is4live tcp /is4 /tmp/current"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut pipe = child.stdin.take().unwrap();
        pipe.write_all(&SERVER).unwrap();
        pipe.write_all(&PSK).unwrap();
    }
    assert!(child.wait().unwrap().success());
}

#[cfg(target_os = "r9")]
fn tcp_gate(endpoint: &Endpoint, channel: &Path, root: &Path, witness_key: [u8; 32]) {
    use cpusrv::admission::listener::Profile;
    use meshsession::segmented::{Body, Exchange, Kind, file_rpc};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};
    let agent = fs::OpenOptions::new().read(true).write(true).open("/mnt/factotum/rpc").unwrap();
    let profile = Profile {
        publication: root.to_owned(),
        receipt: channel.to_owned(),
        witness_key,
        node_digest: crypto::mac::blake3_hash(&endpoint.server),
        domain: endpoint.pin.domain,
        user: "ada".into(),
        uid: Uid::new(WIDE).unwrap(),
        name: "cpu".into(),
        service: Service::Cpu,
        export_root: None,
        epoch_floor: 1,
    };
    let listener = TcpListener::bind("127.0.0.1:17010").unwrap();
    let task = std::thread::spawn(move || {
        let (mut call, _) = listener.accept().unwrap();
        let rpc = file_rpc(agent, 4096).unwrap();
        let _connection = profile.accept(&mut call, rpc).unwrap();
    });
    let client = noise::Client {
        local: noise::Local {
            secret: &CLIENT,
            psk: &PSK,
            credential: &endpoint.client,
            trust: noise::Trust { pin: &endpoint.pin, crl: &endpoint.list, epoch_floor: 1 },
        },
        server_pin: X25519.pubkey_from_secret(&SERVER),
        policy_domain: endpoint.pin.domain,
    };
    let (pending, msg) =
        client.start(now(), noise::Secret::new(random()), noise::Salt::new(random())).unwrap();
    let call = TcpStream::connect("127.0.0.1:17010").unwrap();
    let cancel = AtomicBool::new(false);
    let exchange = Exchange::new(call, Instant::now() + Duration::from_secs(30), &cancel);
    let (response, _) =
        exchange.raw_client("/mnt/cpu", "ada", &Body::new(Kind::Msg1, msg).unwrap()).unwrap();
    pending.finish(&client, now(), &response).unwrap();
    task.join().unwrap();
    println!("is4live: mounted Factotum + certified TCP admission ok");
}

fn run(root: &Path, channel: &Path, phase: &str) {
    let load = |name: &str| fs::read(root.join(name)).unwrap();
    let key = load("witness.pub").try_into().unwrap();
    let pin = RootPin {
        domain: Domain::from_name(DOMAIN),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: load("root.pub").try_into().unwrap(),
        },
    };
    let pins = [pin];
    let pair =
        Pair { signature: &load("users.sig"), users: &load("users"), policy: &load("policy") };
    let old = load("old.crl");
    let new = load("new.crl");
    let initial = load("old.ack");
    let stamp = r9_identity_store::verify_receipt(&initial, &key).unwrap().crl.published_unix;
    let endpoint = Endpoint {
        pin,
        client: load("user.cred"),
        server: load("node.cred"),
        list: CrlState::restore(VerifiedCrl::verify(&old, &pin, stamp).unwrap()),
    };
    let start =
        |crl: &[u8]| Live::start(FileWatch(channel.into()), key, &pins, LIMITS, pair, crl, 4);
    #[cfg(target_os = "r9")]
    if phase == "tcp" {
        tcp_gate(&endpoint, channel, root, key);
        return;
    }
    let restart = phase != "live";
    println!("is4live: pid={} restart={restart}", std::process::id());
    if restart {
        if phase == "cold" {
            receive(channel, &key);
        }
        assert!(start(&old).is_err());
        let mut live = start(&new).unwrap();
        for service in [Service::Import, Service::Cpu] {
            assert_eq!(
                endpoint.login(&mut live, service).err().as_deref(),
                Some("Noise admission refused")
            );
        }
        assert_eq!(live.tick(None).unwrap(), 0);
        println!("is4live: restart rejected stale cache and revoked logins");
        return;
    }
    fs::write(channel, &initial).unwrap();
    let mut live = start(&old).unwrap();
    let mut peers = Vec::new();
    for service in [Service::Cpu, Service::Import] {
        let Accepted { session, session_secret, cap_token } =
            endpoint.login(&mut live, service).unwrap();
        let mut child = Command::new(std::env::args().next().unwrap())
            .arg("worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let writer = child.stdin.take().unwrap();
        let mut reader = child.stdout.take().unwrap();
        let resources = Arc::new(Mutex::new(Some((writer, session_secret, cap_token))));
        let close = resources.clone();
        let login = live
            .register(
                session,
                Arc::new(move || {
                    drop(close.lock().unwrap().take());
                }),
            )
            .unwrap();
        live.dispatch(login, service, "ada", |identity| {
            assert_eq!(
                identity.required_gid,
                Gid(if service == Service::Cpu { 64 } else { IMPORT })
            );
            resources
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .0
                .write_all(b"ok")
                .map_err(|e| e.to_string())
        })
        .unwrap();
        let mut data = [0; 2];
        reader.read_exact(&mut data).unwrap();
        assert_eq!(&data, b"ok");
        if service == Service::Import {
            live.detach(login).unwrap();
        }
        println!("is4live: {service:?} worker pid={}", child.id());
        peers.push((login, service, reader, resources, child));
    }
    println!("is4live: Noise CPU active import detached uid={WIDE} gid={IMPORT}");
    receive(channel, &key);
    assert_eq!(live.tick(Some(&new)).unwrap(), 2);
    for (login, service, mut reader, resources, mut child) in peers {
        assert!(resources.lock().unwrap().is_none());
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
        assert!(child.wait().unwrap().success());
        println!("is4live: {service:?} worker stopped pid={}", child.id());
        assert!(
            live.dispatch(login, service, "ada", |_| -> Result<(), String> {
                panic!("revoked dispatch")
            })
            .is_err()
        );
        assert!(!live.close(login));
    }
    assert_eq!(
        endpoint.login(&mut live, Service::Cpu).err().as_deref(),
        Some("Noise admission refused")
    );
    println!("is4live: revoked active=1 detached=1 EOF=2 denied=2");
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        #[cfg(target_os = "r9")]
        Some("deploy") => deploy::run(&args[1..]),
        #[cfg(target_os = "r9")]
        Some("launch") => launch(),
        Some("worker") => worker(),
        #[cfg(not(target_os = "r9"))]
        Some("provision") => {
            provision::create(Path::new(&args[1]), Path::new(&args[2]), Path::new(&args[3]))
        }
        Some(phase @ ("live" | "restart" | "cold" | "tcp")) => {
            run(Path::new(&args[1]), Path::new(&args[2]), phase)
        }
        _ => panic!("is4live: expected phase and publication paths"),
    }
}
