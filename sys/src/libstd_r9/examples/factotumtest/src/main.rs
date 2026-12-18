//! `factotumtest` exercises `/bin/factotum` on the r9 kernel.
//!
//! Twelve checks, each printing `factotumtest: ok <name>` and ending with
//! `factotumtest: PASS 12 checks`:
//!   1. `rc-mounted-factotum` — `/bin/factotum -s factotum` started by `rc`
//!      is already mounted on `/mnt/factotum` with `/srv/factotum` mode `0666`
//!      and lists only `pass` (the ticket line is fenced behind `-L`).
//!   2. `spawn-and-srv-mount` — `/bin/factotum -L -s factotest -a 127.0.0.1!<p>`
//!      posts `/srv/factotest` (mode `0666`) and mounts cleanly.
//!   3. `ctl-masking-and-delkey` — `ctl` loads keys, masks `!password?`
//!      without leaking secrets, rejects multiline/`!private=` writes, deletes.
//!   4. `pass-protocol` — `pass` RPC returns quoted `<user> <pass>`, `attr`
//!      merges key attributes, `write` returns phase error.
//!   5. `p9any-p9sk1-tcp-authsrv` — `p9any` v1 + `p9sk1` client<->server
//!      mutual auth over live loopback TCP mock `authsrv`, identical 8-byte
//!      DES session secret, `#¤/caphash` capability minted.
//!   6. `p9any-v2-client` — `p9any` v2 client (`v.2 ...` + `OK\0`) completes
//!      against direct `p9sk1` server.
//!   7. `wrong-password-disables` — wrong client password returns `needkey`
//!      and marks the key `disabled=by.factotum` in `ctl`.
//!   8. `tampered-ticket-rejected` — corrupted ticket byte refused with
//!      `error auth server protocol botch`.
//!   9. `mkserverticket-fallback` — when `authsrv` drops connections,
//!      `authid == hostid` succeeds via `mkserverticket` while `authid !=
//!      hostid` fails loudly.
//!  10. `dmexcl-lock` — `/mnt/factotum/log` enforces `DMEXCL` (`file in use`)
//!      and releases on close.
//!  11. `g-getkey-agent` — `/bin/factotum -g` (Harvey `askuser`) prompts for
//!      a `pass` key's `?` fields, sends it to `ctl` masked and usable, and
//!      a cancelled prompt exits non-zero without adding a key.
//!  12. `caphash-capuse-uid-transition` — capability minted by `/bin/factotum`
//!      transitions `/dev/user` from `glenda` to `norbert` via `#¤/capuse`,
//!      and a second write of the same capability is refused (one-shot).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::AsFd;
use std::os::r9::fs::PermissionsExt;
use std::os::r9::{MountFlags, Rfork, bind, mount, rfork_self, unmount};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use factotum::des::{self, DES_KEY_LEN};
use factotum::wire::{
    AERRLEN, AUTH_ERR, AUTH_OK, AUTH_TC, AUTH_TS, AuthInfo, TICKETLEN, TICKREQLEN, Ticket,
    Ticketreq,
};

type R<T = ()> = Result<T, String>;

fn want(cond: bool, msg: impl Into<String>) -> R {
    if cond { Ok(()) } else { Err(msg.into()) }
}

fn read_user() -> R<String> {
    let bytes = fs::read("/dev/user").map_err(|e| format!("read /dev/user: {e}"))?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    Ok(String::from_utf8_lossy(&bytes[..end]).trim().to_string())
}

fn ctl_write(line: &str) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .write(true)
        .open("/mnt/factotum/ctl")
        .map_err(|e| format!("open ctl: {e}"))?;
    f.write_all(line.as_bytes()).map_err(|e| e.to_string())
}

fn ctl_read() -> R<String> {
    // Read in 4096-byte chunks (matching Plan 9 `cat` / `Biobuf`): synthetic
    // `ctl` reports `stat.length == 0`, so `std::fs::read_to_string`'s initial
    // 32-byte probe is shorter than a formatted key line and hits Harvey's
    // `keylist` whole-line cutoff (EOF).
    let mut f = File::open("/mnt/factotum/ctl").map_err(|e| format!("open ctl: {e}"))?;
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read ctl: {e}"))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    String::from_utf8(out).map_err(|e| format!("ctl utf8: {e}"))
}

struct RpcClient {
    file: File,
}

impl RpcClient {
    fn open() -> R<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/mnt/factotum/rpc")
            .map_err(|e| format!("open rpc: {e}"))?;
        Ok(Self { file })
    }

    fn call(&mut self, req: &[u8]) -> R<Vec<u8>> {
        self.file.write_all(req).map_err(|e| format!("rpc write: {e}"))?;
        let mut buf = vec![0u8; 4096];
        let n = self.file.read(&mut buf).map_err(|e| format!("rpc read: {e}"))?;
        buf.truncate(n);
        Ok(buf)
    }

    fn call_str(&mut self, req: &str) -> R<String> {
        let b = self.call(req.as_bytes())?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
}

fn relay_step(src: &mut RpcClient, dst: &mut RpcClient, label: &str) -> R {
    let msg = src.call(b"read")?;
    want(
        msg.starts_with(b"ok "),
        format!("{label}: expected 'ok ' from read, got {:?}", String::from_utf8_lossy(&msg)),
    )?;
    let mut w = Vec::with_capacity(6 + msg.len() - 3);
    w.extend_from_slice(b"write ");
    w.extend_from_slice(&msg[3..]);
    let ans = dst.call(&w)?;
    want(
        ans == b"ok",
        format!("{label}: expected 'ok' from write, got {:?}", String::from_utf8_lossy(&ans)),
    )
}

fn start_mock_authsrv(
    keys: Arc<Mutex<BTreeMap<(String, String), [u8; DES_KEY_LEN]>>>,
    online: Arc<AtomicBool>,
) -> R<u16> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind mock authsrv: {e}"))?;
    let port = listener.local_addr().map_err(|e| format!("local_addr: {e}"))?.port();
    thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else { break };
            if !online.load(Ordering::SeqCst) {
                drop(stream);
                continue;
            }
            let mut trbuf = [0u8; TICKREQLEN];
            if stream.read_exact(&mut trbuf).is_err() {
                continue;
            }
            let tr = Ticketreq::decode(&trbuf);
            let dom = String::from_utf8_lossy(&tr.authdom).into_owned();
            let hostid = String::from_utf8_lossy(&tr.hostid).into_owned();
            let authid = String::from_utf8_lossy(&tr.authid).into_owned();
            let tbl = keys.lock().unwrap();
            let ckey = tbl.get(&(dom.clone(), hostid)).copied();
            let skey = tbl.get(&(dom, authid)).copied();
            drop(tbl);
            match (ckey, skey) {
                (Some(ck), Some(sk)) => {
                    let mut sess = [0u8; DES_KEY_LEN];
                    for (i, b) in sess.iter_mut().enumerate() {
                        *b = tr.chal[i] ^ (0x41u8.wrapping_add((i as u8).wrapping_mul(13)));
                    }
                    let mut t = Ticket {
                        num: AUTH_TC,
                        chal: tr.chal,
                        cuid: tr.uid.clone(),
                        suid: tr.uid.clone(),
                        key: sess,
                    };
                    let mut resp = Vec::with_capacity(1 + 2 * TICKETLEN);
                    resp.push(AUTH_OK);
                    resp.extend_from_slice(&t.encode(Some(&ck)));
                    t.num = AUTH_TS;
                    resp.extend_from_slice(&t.encode(Some(&sk)));
                    let _ = stream.write_all(&resp);
                }
                _ => {
                    let mut resp = [0u8; 1 + AERRLEN];
                    resp[0] = AUTH_ERR;
                    let msg = b"unknown user";
                    resp[1..1 + msg.len()].copy_from_slice(msg);
                    let _ = stream.write_all(&resp);
                }
            }
        }
    });
    Ok(port)
}

fn check_rc_mounted() -> R {
    let proto = fs::read_to_string("/mnt/factotum/proto")
        .map_err(|e| format!("read /mnt/factotum/proto: {e}"))?;
    let meta = fs::metadata("/srv/factotum").map_err(|e| format!("stat /srv/factotum: {e}"))?;
    let mode = meta.permissions().mode() & 0o777;
    println!(
        "factotumtest: rc-mounted /mnt/factotum/proto={:?}; /srv/factotum mode={mode:o}",
        proto.replace('\n', ",")
    );
    want(proto == "pass\n", format!("unexpected proto: {proto:?}"))?;
    want(mode == 0o666, format!("expected /srv/factotum mode 666, got {mode:o}"))
}

fn check_spawn_and_srv_mount(port: u16) -> R {
    let addr = format!("127.0.0.1!{port}");
    let status = Command::new("/bin/factotum")
        .args(["-L", "-s", "factotest", "-m", "/mnt", "-a", &addr])
        .status()
        .map_err(|e| format!("spawn /bin/factotum: {e}"))?;
    want(status.success(), format!("/bin/factotum exited {status}"))?;

    let meta = fs::metadata("/srv/factotest").map_err(|e| format!("stat /srv/factotest: {e}"))?;
    let mode = meta.permissions().mode() & 0o777;
    want(mode == 0o666, format!("expected /srv/factotest mode 666, got {mode:o}"))?;

    let srv = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/srv/factotest")
        .map_err(|e| format!("open /srv/factotest: {e}"))?;
    mount(srv.as_fd(), None, Path::new("/mnt"), MountFlags::MREPL, "")
        .map_err(|e| format!("mount /srv/factotest: {e}"))?;
    drop(srv);

    let mut names: Vec<String> = fs::read_dir("/mnt/factotum")
        .map_err(|e| format!("readdir /mnt/factotum: {e}"))?
        .map(|e| e.map(|de| de.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("readdir entry: {e}"))?;
    names.sort();
    println!("factotumtest: /srv/factotest mode={mode:o} mounted; /mnt/factotum holds {names:?}");
    want(
        names == ["confirm", "ctl", "log", "needkey", "proto", "rpc"],
        format!("unexpected dir listing: {names:?}"),
    )
}

fn check_ctl_masking_and_delkey() -> R {
    ctl_write("key proto=pass service=probe user=alice !password='s p'\n")?;
    ctl_write("key proto=pass service=temp user=tmp !password=temppw\n")?;
    ctl_write("key proto=p9sk1 dom=DEMO-r9 user=bootes !password=srv-secret-0601\n")?;
    ctl_write("key proto=p9sk1 dom=DEMO-r9 user=norbert !password=cli-secret-0601\n")?;

    let listing = ctl_read()?;
    want(listing.contains("proto=p9sk1"), format!("missing p9sk1 in ctl: {listing:?}"))?;
    want(listing.contains("!password?"), format!("missing !password? in ctl: {listing:?}"))?;
    for leaked in ["srv-secret-0601", "cli-secret-0601", "temppw", "s p"] {
        want(!listing.contains(leaked), format!("SECRET LEAKED in ctl: {leaked}"))?;
    }

    want(
        ctl_write("key proto=pass user=a !password=b\nkey proto=pass user=c !password=d\n")
            .is_err(),
        "multiline ctl write must fail",
    )?;
    want(ctl_write("delkey !password=temppw").is_err(), "delkey !password=val must fail")?;
    ctl_write("delkey service=temp !password?")?;
    want(ctl_write("delkey service=temp").is_err(), "delkey of missing key must fail")?;
    let after = ctl_read()?;
    want(!after.contains("service=temp"), "deleted key still in ctl")?;
    println!(
        "factotumtest: ctl loaded 3 keys, masked !password?, refused multiline and !private=val"
    );
    Ok(())
}

fn check_pass_protocol() -> R {
    let mut rpc = RpcClient::open()?;
    want(rpc.call_str("start proto=pass service=probe")? == "ok", "pass start failed")?;
    let val = rpc.call_str("read")?;
    let attr = rpc.call_str("attr")?;
    let ph = rpc.call_str("write nope")?;
    println!("factotumtest: pass read={val:?}; attr={attr:?}; write={ph:?}");
    want(val == "ok alice 's p'", format!("unexpected pass read: {val:?}"))?;
    want(attr.contains("user=alice"), format!("unexpected pass attr: {attr:?}"))?;
    want(ph.starts_with("phase "), format!("expected phase error, got {ph:?}"))
}

fn check_p9any_p9sk1_tcp_authsrv() -> R<String> {
    let mut cli = RpcClient::open()?;
    let mut srv = RpcClient::open()?;
    want(cli.call_str("start proto=p9any role=client user=norbert")? == "ok", "cli start")?;
    want(srv.call_str("start proto=p9any role=server user=bootes")? == "ok", "srv start")?;

    // p9any v1 negotiation: server -> client -> server
    relay_step(&mut srv, &mut cli, "p9any protos")?;
    relay_step(&mut cli, &mut srv, "p9any choice")?;
    // p9sk1 4 messages: cchal -> treq (hits TCP authsrv) -> ticket+cauth -> sauth
    relay_step(&mut cli, &mut srv, "p9sk1 cchal")?;
    relay_step(&mut srv, &mut cli, "p9sk1 treq")?;
    relay_step(&mut cli, &mut srv, "p9sk1 ticket+auth")?;
    relay_step(&mut srv, &mut cli, "p9sk1 sauth")?;

    want(cli.call_str("read")? == "done haveai", "cli done haveai")?;
    want(srv.call_str("read")? == "done haveai", "srv done haveai")?;
    let sattr = srv.call_str("attr")?;
    want(
        sattr.contains("proto=p9sk1") && sattr.contains("dom=DEMO-r9"),
        format!("unexpected server attr: {sattr:?}"),
    )?;

    let cai_raw = cli.call(b"authinfo")?;
    let sai_raw = srv.call(b"authinfo")?;
    want(cai_raw.starts_with(b"ok ") && sai_raw.starts_with(b"ok "), "authinfo ok")?;
    let (cai, _) = AuthInfo::decode(&cai_raw[3..]).ok_or("decode client AuthInfo")?;
    let (sai, _) = AuthInfo::decode(&sai_raw[3..]).ok_or("decode server AuthInfo")?;
    want(cai.cuid == b"norbert" && cai.suid == b"norbert", "client cuid/suid")?;
    want(sai.cuid == b"norbert" && sai.suid == b"norbert", "server cuid/suid")?;
    want(cai.secret.len() == 8 && cai.secret == sai.secret, "matching 8-byte DES secret")?;
    let cap_str = String::from_utf8(sai.cap.clone()).map_err(|e| format!("cap utf8: {e}"))?;
    want(cap_str.starts_with("glenda@norbert@"), format!("unexpected cap: {cap_str:?}"))?;
    println!(
        "factotumtest: p9any+p9sk1 over TCP authsrv succeeded; cuid=norbert secret={}B cap_prefix=glenda@norbert@",
        sai.secret.len()
    );
    Ok(cap_str)
}

fn check_p9any_v2_client() -> R {
    let mut cli = RpcClient::open()?;
    let mut srv = RpcClient::open()?;
    want(cli.call_str("start proto=p9any role=client user=norbert")? == "ok", "v2 cli start")?;
    want(cli.call(b"write v.2 bogus@X p9sk1@DEMO-r9\0")? == b"ok", "v2 write protos")?;
    let chosen = cli.call(b"read")?;
    want(chosen == b"ok p9sk1 DEMO-r9\0", format!("v2 chosen: {chosen:?}"))?;
    want(cli.call(b"write OK\0")? == b"ok", "v2 OK")?;

    want(
        srv.call_str("start proto=p9sk1 role=server user=bootes dom=DEMO-r9")? == "ok",
        "v2 srv start",
    )?;
    relay_step(&mut cli, &mut srv, "v2 cchal")?;
    relay_step(&mut srv, &mut cli, "v2 treq")?;
    relay_step(&mut cli, &mut srv, "v2 ticket+auth")?;
    relay_step(&mut srv, &mut cli, "v2 sauth")?;

    let cai_raw = cli.call(b"authinfo")?;
    let sai_raw = srv.call(b"authinfo")?;
    let (cai, _) = AuthInfo::decode(&cai_raw[3..]).ok_or("v2 client ai")?;
    let (sai, _) = AuthInfo::decode(&sai_raw[3..]).ok_or("v2 server ai")?;
    want(cai.secret.len() == 8 && cai.secret == sai.secret, "v2 matching secret")?;
    println!("factotumtest: p9any v2 client negotiated p9sk1 and matched 8-byte secret");
    Ok(())
}

fn check_wrong_password_disables() -> R {
    ctl_write("key proto=p9sk1 dom=DEMO-r9 user=eve role=client !password=WRONGPW\n")?;
    let mut cli = RpcClient::open()?;
    let mut srv = RpcClient::open()?;
    want(cli.call_str("start proto=p9sk1 role=client user=eve")? == "ok", "eve cli start")?;
    want(srv.call_str("start proto=p9sk1 role=server user=bootes")? == "ok", "eve srv start")?;
    relay_step(&mut cli, &mut srv, "eve cchal")?;
    let treq = srv.call(b"read")?;
    want(treq.starts_with(b"ok "), "eve treq read")?;
    let mut w = b"write ".to_vec();
    w.extend_from_slice(&treq[3..]);
    let reply = String::from_utf8_lossy(&cli.call(&w)?).into_owned();
    let ctl = ctl_read()?;
    println!(
        "factotumtest: wrong password reply={reply:?}; disabled in ctl={}",
        ctl.contains("disabled=by.factotum")
    );
    want(reply.starts_with("needkey "), format!("expected needkey, got {reply:?}"))?;
    want(ctl.contains("disabled=by.factotum"), format!("key not disabled in ctl: {ctl:?}"))?;
    ctl_write("delkey user=eve")?;
    Ok(())
}

fn check_tampered_ticket_rejected() -> R {
    let mut cli = RpcClient::open()?;
    let mut srv = RpcClient::open()?;
    want(cli.call_str("start proto=p9sk1 role=client user=norbert")? == "ok", "t cli start")?;
    want(srv.call_str("start proto=p9sk1 role=server user=bootes")? == "ok", "t srv start")?;
    relay_step(&mut cli, &mut srv, "t cchal")?;
    relay_step(&mut srv, &mut cli, "t treq")?;
    let tk = cli.call(b"read")?;
    want(tk.starts_with(b"ok ") && tk.len() == 3 + TICKETLEN + 13, "t tk read")?;
    let mut w = b"write ".to_vec();
    w.extend_from_slice(&tk[3..]);
    w[6] ^= 0x01; // corrupt first byte of server ticket
    let reply = String::from_utf8_lossy(&srv.call(&w)?).into_owned();
    println!("factotumtest: tampered ticket reply={reply:?}");
    want(reply == "error auth server protocol botch", format!("expected botch, got {reply:?}"))
}

fn check_mkserverticket_fallback(online: &AtomicBool) -> R {
    online.store(false, Ordering::SeqCst);

    // 1. bootes -> bootes (authid == hostid): succeeds via mkserverticket.
    let mut cli = RpcClient::open()?;
    let mut srv = RpcClient::open()?;
    want(cli.call_str("start proto=p9sk1 role=client user=bootes")? == "ok", "self cli start")?;
    want(srv.call_str("start proto=p9sk1 role=server user=bootes")? == "ok", "self srv start")?;
    relay_step(&mut cli, &mut srv, "self cchal")?;
    relay_step(&mut srv, &mut cli, "self treq")?;
    relay_step(&mut cli, &mut srv, "self ticket+auth")?;
    relay_step(&mut srv, &mut cli, "self sauth")?;
    let cai_raw = cli.call(b"authinfo")?;
    let sai_raw = srv.call(b"authinfo")?;
    let (cai, _) = AuthInfo::decode(&cai_raw[3..]).ok_or("self client ai")?;
    let (sai, _) = AuthInfo::decode(&sai_raw[3..]).ok_or("self server ai")?;
    want(cai.secret == sai.secret && cai.suid == b"bootes", "self-ticket secret/suid")?;

    // 2. norbert -> bootes (authid != hostid): must fail while authsrv is offline.
    let mut cli2 = RpcClient::open()?;
    let mut srv2 = RpcClient::open()?;
    want(cli2.call_str("start proto=p9sk1 role=client user=norbert")? == "ok", "off cli start")?;
    want(srv2.call_str("start proto=p9sk1 role=server user=bootes")? == "ok", "off srv start")?;
    relay_step(&mut cli2, &mut srv2, "off cchal")?;
    let treq = srv2.call(b"read")?;
    let mut w = b"write ".to_vec();
    w.extend_from_slice(&treq[3..]);
    let reply = String::from_utf8_lossy(&cli2.call(&w)?).into_owned();
    online.store(true, Ordering::SeqCst);
    println!(
        "factotumtest: offline authsrv: bootes->bootes ok via mkserverticket; norbert->bootes={reply:?}"
    );
    want(reply.starts_with("error "), format!("expected offline error, got {reply:?}"))
}

fn check_dmexcl_lock() -> R {
    let f1 = File::open("/mnt/factotum/log").map_err(|e| format!("open log #1: {e}"))?;
    let second = File::open("/mnt/factotum/log");
    want(second.is_err(), "second open of DMEXCL log must fail")?;
    let err_msg = second.unwrap_err().to_string();
    drop(f1);
    let _f3 = File::open("/mnt/factotum/log").map_err(|e| format!("reopen log after drop: {e}"))?;
    println!(
        "factotumtest: DMEXCL log second open refused ({err_msg}); reopened cleanly after close"
    );
    Ok(())
}

/// Run `factotum -g params` with `input` as its console: a re-exec of this
/// program binds `#e` over `/dev` in a private namespace, so `/dev/cons` is
/// absent and the prompt falls back to stdin and stderr.
fn run_getkey(params: &str, input: &[u8]) -> R<(bool, String)> {
    let me = std::env::args().next().unwrap_or_else(|| "/bin/factotumtest".into());
    let mut child = Command::new(me)
        .args(["--getkey-child", params])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn getkey child: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("getkey child has no stdin")?;
    stdin.write_all(input).map_err(|e| format!("write getkey input: {e}"))?;
    drop(stdin);
    let out = child.wait_with_output().map_err(|e| format!("wait getkey child: {e}"))?;
    Ok((out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned()))
}

fn getkey_child(params: &str) -> ExitCode {
    let ran = (|| -> R<bool> {
        rfork_self(Rfork::RFNAMEG).map_err(|e| format!("rfork_self(RFNAMEG): {e}"))?;
        bind(Path::new("#e"), Path::new("/dev"), MountFlags::MREPL)
            .map_err(|e| format!("bind #e /dev: {e}"))?;
        let status = Command::new("/bin/factotum")
            .args(["-g", params])
            .status()
            .map_err(|e| format!("run factotum -g: {e}"))?;
        Ok(status.success())
    })();
    match ran {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("factotumtest getkey child: {e}");
            ExitCode::FAILURE
        }
    }
}

fn check_g_getkey_agent() -> R {
    let (ok, err) =
        run_getkey("proto=pass service=getkey user? !password?", b"gina\ngk-secret-11\n")?;
    println!("factotumtest: factotum -g pass ok={ok} stderr={:?}", err.trim());
    want(ok, format!("factotum -g pass failed: {err:?}"))?;
    want(
        err.contains("!Adding key: proto=pass service=getkey"),
        format!("missing !Adding key prompt: {err:?}"),
    )?;
    want(err.contains("password: "), format!("missing password prompt: {err:?}"))?;
    want(!err.contains("gk-secret-11"), "SECRET LEAKED in -g prompt")?;

    let listing = ctl_read()?;
    want(
        listing.contains("proto=pass service=getkey user=gina !password?"),
        format!("-g key missing from ctl: {listing:?}"),
    )?;
    want(!listing.contains("gk-secret-11"), "SECRET LEAKED in ctl")?;
    let mut rpc = RpcClient::open()?;
    want(rpc.call_str("start proto=pass service=getkey")? == "ok", "pass start for -g key")?;
    let val = rpc.call_str("read")?;
    want(val == "ok gina gk-secret-11", format!("unexpected -g key read: {val:?}"))?;
    ctl_write("delkey service=getkey")?;

    let (ok, err) = run_getkey("proto=pass service=getkey2 user? !password?", b"")?;
    want(!ok, "cancelled factotum -g must exit non-zero")?;
    want(err.contains("user terminated key input"), format!("unexpected cancel stderr: {err:?}"))?;
    want(!ctl_read()?.contains("service=getkey2"), "cancelled -g still added a key")?;
    println!("factotumtest: -g key loaded masked and read back; cancelled prompt added nothing");
    Ok(())
}

fn check_caphash_capuse(cap: &str) -> R {
    let before = read_user()?;
    want(before == "glenda", format!("expected initial user glenda, got {before:?}"))?;
    let mut capuse = OpenOptions::new()
        .write(true)
        .open("#¤/capuse")
        .map_err(|e| format!("open #¤/capuse: {e}"))?;
    capuse.write_all(cap.as_bytes()).map_err(|e| format!("write #¤/capuse: {e}"))?;
    let after = read_user()?;
    want(after == "norbert", format!("expected user norbert after capuse, got {after:?}"))?;

    // Replay of the same one-shot capability must fail.
    let replay = capuse.write_all(cap.as_bytes());
    want(replay.is_err(), "capability replay must fail")?;
    let replay_err = replay.unwrap_err().to_string();
    println!(
        "factotumtest: #¤/capuse changed /dev/user {before} -> {after}; replay refused ({replay_err})"
    );
    Ok(())
}

fn run() -> R {
    println!(
        "factotumtest: live Rust /bin/factotum over r9 9P, loopback TCP authsrv, and #¤/capuse"
    );
    let mut passed = 0usize;

    check_rc_mounted().map_err(|e| format!("rc-mounted-factotum: {e}"))?;
    println!("factotumtest: ok rc-mounted-factotum");
    passed += 1;

    // Isolate our namespace before mounting `/srv/factotest` on `/mnt` so `rc`'s
    // own `/mnt/factotum` mount stays untouched.
    rfork_self(Rfork::RFNAMEG).map_err(|e| format!("rfork_self(RFNAMEG): {e}"))?;

    let keys = Arc::new(Mutex::new(BTreeMap::from([
        (("DEMO-r9".to_string(), "bootes".to_string()), des::passtokey(b"srv-secret-0601")),
        (("DEMO-r9".to_string(), "norbert".to_string()), des::passtokey(b"cli-secret-0601")),
        (("DEMO-r9".to_string(), "eve".to_string()), des::passtokey(b"REAL-EVE-PW")),
    ])));
    let online = Arc::new(AtomicBool::new(true));
    let port = start_mock_authsrv(keys, Arc::clone(&online))?;

    check_spawn_and_srv_mount(port).map_err(|e| format!("spawn-and-srv-mount: {e}"))?;
    println!("factotumtest: ok spawn-and-srv-mount");
    passed += 1;

    check_ctl_masking_and_delkey().map_err(|e| format!("ctl-masking-and-delkey: {e}"))?;
    println!("factotumtest: ok ctl-masking-and-delkey");
    passed += 1;

    check_pass_protocol().map_err(|e| format!("pass-protocol: {e}"))?;
    println!("factotumtest: ok pass-protocol");
    passed += 1;

    let cap =
        check_p9any_p9sk1_tcp_authsrv().map_err(|e| format!("p9any-p9sk1-tcp-authsrv: {e}"))?;
    println!("factotumtest: ok p9any-p9sk1-tcp-authsrv");
    passed += 1;

    check_p9any_v2_client().map_err(|e| format!("p9any-v2-client: {e}"))?;
    println!("factotumtest: ok p9any-v2-client");
    passed += 1;

    check_wrong_password_disables().map_err(|e| format!("wrong-password-disables: {e}"))?;
    println!("factotumtest: ok wrong-password-disables");
    passed += 1;

    check_tampered_ticket_rejected().map_err(|e| format!("tampered-ticket-rejected: {e}"))?;
    println!("factotumtest: ok tampered-ticket-rejected");
    passed += 1;

    check_mkserverticket_fallback(&online).map_err(|e| format!("mkserverticket-fallback: {e}"))?;
    println!("factotumtest: ok mkserverticket-fallback");
    passed += 1;

    check_dmexcl_lock().map_err(|e| format!("dmexcl-lock: {e}"))?;
    println!("factotumtest: ok dmexcl-lock");
    passed += 1;

    check_g_getkey_agent().map_err(|e| format!("g-getkey-agent: {e}"))?;
    println!("factotumtest: ok g-getkey-agent");
    passed += 1;

    // Clean up our mount before switching uid and exiting.
    let _ = unmount(None, Path::new("/mnt"));

    check_caphash_capuse(&cap).map_err(|e| format!("caphash-capuse-uid-transition: {e}"))?;
    println!("factotumtest: ok caphash-capuse-uid-transition");
    passed += 1;

    println!("factotumtest: PASS {passed} checks");
    Ok(())
}

/// `TEST_MMU_RFNOLEGACY`'s in-guest half: bit 18 is live,
/// idempotent, and inherited across a plain rfork.  The refusal half
/// (an untrusted chan is refused at walk/open/bind) is pinned on the host
/// where a gateway chan can be built.
fn probe_rfno_legacy() -> R {
    rfork_self(Rfork::RFNOLEGACY).map_err(|e| format!("rfork_self(RFNOLEGACY): {e}"))?;
    rfork_self(Rfork::RFNOLEGACY).map_err(|e| format!("second rfork_self(RFNOLEGACY): {e}"))?;
    println!("factotumtest: TEST_MMU_RFNOLEGACY: ok bit-18 live and idempotent");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if let [_, flag, params] = args.as_slice()
        && flag == "--getkey-child"
    {
        return getkey_child(params);
    }
    if std::env::args().any(|arg| arg == "--probe-rfno-legacy") {
        return match probe_rfno_legacy() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                println!("factotumtest: FAIL TEST_MMU_RFNOLEGACY: {e}");
                ExitCode::FAILURE
            }
        };
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            println!("factotumtest: FAIL {e}");
            ExitCode::FAILURE
        }
    }
}
