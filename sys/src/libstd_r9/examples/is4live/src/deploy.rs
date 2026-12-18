//! Dedicated loopback-only guest fixture for the installed listener and client binaries.

use super::*;
mod sessions;
use crypto::lane::{Direction, MeshLane};
use meshsession::segmented::{file_rpc, terminal};
use r9_9p::{Msg, NOFID};
use r9term_proto::mux::{self, Extensions, SealedAeadMux, read_lane_frame, write_lane_frame};
use std::net::TcpStream;

fn setup() {
    fs::create_dir("/tmp/public").unwrap();
    for name in ["users.sig", "users", "policy", "node.cred", "user.cred", "current.crl"] {
        fs::write(format!("/tmp/public/{name}"), fs::read(format!("/is4/{name}")).unwrap())
            .unwrap();
    }
    fs::write("/tmp/current", fs::read("/is4/old.ack").unwrap()).unwrap();
    println!("is4deploy: publication ready");
}

fn service_account() {
    let user = fs::read_to_string("#c/user").unwrap();
    let host = fs::read_to_string("#c/hostowner").unwrap();
    assert_eq!(user.trim(), host.trim());
    assert_ne!(host.trim(), "ada");
    let (cap, hash) = factotum::cap::mkcap_with_random(user.trim(), "ada", &random());
    let write = |path: &str, data: &[u8]| {
        fs::OpenOptions::new().write(true).open(path).unwrap().write_all(data).unwrap()
    };
    write("#¤/caphash", &hash);
    write("#¤/capuse", cap.as_bytes());
    assert_eq!(fs::read_to_string("#c/user").unwrap().trim(), "ada");
    assert_eq!(fs::read_to_string("#c/hostowner").unwrap(), host);
}

fn launch(service: &str, server: bool) {
    assert!(matches!(service, "cpu" | "import" | "native"));
    let role = if server { "server" } else { "client" };
    let mut child = Command::new("/bin/rc")
        .arg(format!("/is4/{service}-{role}.rc"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut pipe = child.stdin.take().unwrap();
        pipe.write_all(if server { &SERVER } else { &CLIENT }).unwrap();
        pipe.write_all(&PSK).unwrap();
    }
    assert!(child.wait().unwrap().success());
    println!("is4deploy: {service} {role} done");
}

fn read_export(user: &str, tree: &str, refusal: Option<&str>) {
    let mut tcp = TcpStream::connect("127.0.0.1:17011").unwrap();
    let file = fs::OpenOptions::new().read(true).write(true).open("/mnt/factotum/rpc").unwrap();
    let result =
        terminal::dial(&mut tcp, file_rpc(file, 4096).unwrap(), "import", "/mnt/export", "ada");
    if refusal == Some("revoked") {
        assert_eq!(result.err().as_deref(), Some("server refused: refused"));
        println!("is4deploy: revoked peer refused");
        return;
    }
    let channel = result.unwrap();
    let mut mux = SealedAeadMux::bootstrap(
        &channel.session_secret,
        &channel.h0,
        Direction::ClientToServer,
        Direction::ServerToClient,
        channel.msize,
        false,
    );
    let mut buf = vec![0; channel.msize as usize];
    for request in [
        Msg::Tattach {
            tag: 1,
            fid: 1,
            afid: NOFID,
            uname: user.as_bytes().to_vec(),
            aname: format!("/mnt/export{tree}").into_bytes(),
        },
        Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"probe".to_vec()] },
        Msg::Topen { tag: 3, fid: 2, mode: 0 },
        Msg::Tread { tag: 4, fid: 2, offset: 0, count: 128 },
    ] {
        let raw = request.to_vec().unwrap();
        let cap = Extensions::encode_cap_token(&channel.token);
        let (mask, tlvs) =
            if request.tag() == 1 { (mux::EXT_CAP_TOKEN, &cap[..]) } else { (0, &[][..]) };
        let lane = MeshLane::Metadata;
        let n =
            mux.seal(lane, raw[4], request.tag(), [0; 8], mask, tlvs, &raw[7..], &mut buf).unwrap();
        write_lane_frame(&mut tcp, lane, &buf[..n]).unwrap();
        let (lane, n) = read_lane_frame(&mut tcp, &mut buf, channel.msize).unwrap().unwrap();
        let reply = mux.open(lane, &mut buf[..n]).unwrap();
        assert_eq!(reply.header.tag, request.tag());
        if let Some(why) = refusal {
            assert_eq!(reply.header.typ, 107);
            assert_eq!(&reply.body[2..], why.as_bytes());
            println!("is4deploy: refused {why}");
            return;
        }
        assert_eq!(reply.header.typ, raw[4] + 1);
        if request.tag() == 4 {
            assert_eq!(reply.body, b"\x0b\0\0\0is4-export\n");
        }
    }
    println!("is4deploy: sealed export read ok");
    let mut byte = [0];
    assert_eq!(tcp.read(&mut byte).unwrap(), 0);
    println!("is4deploy: idle import EOF");
}

pub fn run(args: &[String]) {
    match args[0].as_str() {
        "graphics" => sessions::graphics(),
        "sibling" => sessions::sibling(),
        "revoke" => sessions::revoke(),
        "move" | "moving" | "receive" => {
            let dst = "169.254.9.2:17123";
            let role = args[0].as_str();
            let mut cmd = if role == "move" {
                let mut cmd = Command::new("/bin/factotum");
                cmd.args(["login-v3", "/is4/cpu-client.conf", "/bin/is4live", "deploy", "moving"]);
                cmd
            } else {
                let mut cmd = Command::new("/bin/migd");
                if role == "moving" {
                    cmd.args(["--send-v3", dst, "/is4/move-client.conf"]);
                } else {
                    cmd.args(["--receive-v3", dst, "/is4/move-server.conf"]);
                }
                cmd
            };
            let mut child = cmd.stdin(Stdio::piped()).spawn().unwrap();
            let mut pipe = child.stdin.take().unwrap();
            pipe.write_all(if role == "receive" { &SERVER } else { &CLIENT }).unwrap();
            pipe.write_all(&PSK).unwrap();
            drop(pipe);
            if role == "moving" {
                use std::os::r9::process::CommandExt;
                while !Path::new("/tmp/end-move").exists() {
                    assert!(child.try_wait().unwrap().is_none(), "migration stopped early");
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                panic!("logout: {}", Command::new("/bin/session").arg("logout").exec());
            }
            let status = child.wait().unwrap();
            assert_eq!(status.success(), role == "receive");
            println!("is5: {role} supervisor reaped");
        }
        "sessions" => sessions::run(),
        "member" => sessions::member(&args[1]),
        "setup" => setup(),
        "native-server" => {
            let mut ctl = fs::OpenOptions::new().write(true).open("#m/ctl").unwrap();
            let cmd = format!(
                "export-v2 17012 import /mnt/factotum/rpc ada {WIDE} 1 /tmp/public /tmp/current /is4/witness.pub"
            );
            assert!(ctl.write_all(cmd.as_bytes()).is_err());
            assert_ne!(fs::read("/tmp/current").unwrap(), fs::read("/is4/old.ack").unwrap());
            println!("is4deploy: native export stopped");
        }
        "native-client" => {
            service_account();
            let mut ctl = fs::OpenOptions::new().write(true).open("#m/ctl").unwrap();
            ctl.write_all(b"mount-v2 17012 import /mnt/factotum/rpc ada 127.0.0.1 /n").unwrap();
            assert_eq!(fs::read("/n/probe").unwrap(), b"is4-export\n");
            assert!(fs::read("/n/lib/namespace").is_err());
            println!("is4deploy: native sealed read ok");
            let old = fs::read("/is4/old.ack").unwrap();
            while fs::read("/tmp/current").unwrap() == old {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
            assert!(fs::read("/n/probe").is_err());
            println!("is4deploy: native revoked read refused");
        }
        "seat" => {
            let service = &args[1];
            assert!(matches!(service.as_str(), "cpu" | "import"));
            service_account();
            println!("is4deploy: {service} seat=ada");
            let mut child =
                Command::new("/bin/rc").arg(format!("/is4/{service}-seat.rc")).spawn().unwrap();
            let stop = format!("/tmp/stop-{service}");
            while !Path::new(&stop).exists() {
                assert!(child.try_wait().unwrap().is_none(), "listener exited early");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
            println!("is4deploy: {service} reaped pid={}", child.id());
        }
        "listen" => launch(&args[1], true),
        "dial" => launch(&args[1], false),
        "read" => {
            let root = "/usr/ada";
            if fs::read("/tmp/current").unwrap() != fs::read("/is4/old.ack").unwrap() {
                read_export("ada", root, Some("revoked"));
            } else {
                read_export("bea", root, Some("import: wrong user"));
                read_export("ada", "/usr/bea", Some("import: tree not authorized"));
                read_export("ada", root, None);
            }
        }
        "publish" => {
            let key = fs::read("/is4/witness.pub").unwrap().try_into().unwrap();
            receive(Path::new("/tmp/next"), &key);
            let bytes = fs::read("/is4/new.crl").unwrap();
            let receipt = fs::read("/tmp/next").unwrap();
            let floor = r9_identity_store::verify_receipt(&receipt, &key).unwrap();
            assert_eq!(crypto::mac::blake3_hash(&bytes), floor.crl.digest);
            fs::write("/tmp/public/current.crl", bytes).unwrap();
            fs::write("/tmp/current", receipt).unwrap();
            println!("is4deploy: revocation published");
        }
        _ => panic!("invalid deployment phase"),
    }
}
