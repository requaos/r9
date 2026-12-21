//! Core of r9's `factotum` authentication agent.
//!
//! Ordinary portable `std` with no `unsafe` (`#![forbid(unsafe_code)]`) and
//! no external crates.io dependencies — only the sibling userland crates
//! `r9-9p` and `r9-cmdlib`.  All cryptography, wire formats, protocol state
//! machines, and 9P file handlers live here and are tested directly on the
//! host (`cargo xtask test-user`) and pinned against Harvey's C sources as
//! compiled.

#![forbid(unsafe_code)]

pub mod attr;
pub mod cap;
pub mod crlview;
pub mod des;
pub mod env;
pub mod fs;
pub mod getkey;
pub mod keyring;
pub mod login;
pub mod meshkey;
pub mod migration;
pub mod ndb;
pub mod proto;
pub mod rpc;
pub mod supervise;
pub mod vault;
pub mod wifi;
pub mod wire;

#[cfg(test)]
mod tests {
    use crate::{cap, des, wire};

    fn unhex(s: &str) -> Vec<u8> {
        if s == "-" {
            return Vec::new();
        }
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    fn hex(b: &[u8]) -> String {
        if b.is_empty() {
            return "-".to_string();
        }
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn golden_donor_crypto_and_wire_vectors_match() {
        let mut count = 0usize;
        for raw in include_str!("../tests/donor_crypto.txt").lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (lhs, expected) = line.split_once(" | ").expect("vector separator");
            let toks: Vec<&str> = lhs.split_whitespace().collect();
            let got = match toks[0] {
                "P" => format!("P {}", hex(&des::passtokey(&unhex(toks[1])))),
                "K" => {
                    let k56: [u8; 7] = unhex(toks[1]).try_into().unwrap();
                    let k64 = des::des56to64(&k56);
                    format!("K {} {}", hex(&k64), hex(&des::des64to56(&k64)))
                }
                "B" => {
                    let k56: [u8; 7] = unhex(toks[1]).try_into().unwrap();
                    let mut blk: [u8; 8] = unhex(toks[2]).try_into().unwrap();
                    let sched = des::DesSchedule::from_key7(&k56);
                    sched.block_cipher(&mut blk, false);
                    let mut dec = blk;
                    sched.block_cipher(&mut dec, true);
                    format!("B {} {}", hex(&blk), hex(&dec))
                }
                "E" => {
                    let k56: [u8; 7] = unhex(toks[1]).try_into().unwrap();
                    let mut buf = unhex(toks[2]);
                    let r1 = i32::from(des::encrypt(&k56, &mut buf));
                    let mut dec = buf.clone();
                    let r2 = i32::from(des::decrypt(&k56, &mut dec));
                    format!("E {r1} {r2} {} {}", hex(&buf), hex(&dec))
                }
                "T" => {
                    let t = wire::Ticket {
                        num: toks[1].parse::<i32>().unwrap() as u8,
                        chal: unhex(toks[2]).try_into().unwrap(),
                        cuid: unhex(toks[3]),
                        suid: unhex(toks[4]),
                        key: unhex(toks[5]).try_into().unwrap(),
                    };
                    let key: Option<[u8; 7]> = if toks[6] == "-" {
                        None
                    } else {
                        Some(unhex(toks[6]).try_into().unwrap())
                    };
                    let w = t.encode(key.as_ref());
                    let t2 = wire::Ticket::decode(&w, key.as_ref());
                    format!(
                        "T {} {} {} {} {} {} {}",
                        w.len(),
                        hex(&w),
                        t2.num,
                        hex(&t2.chal),
                        hex(&t2.cuid),
                        hex(&t2.suid),
                        hex(&t2.key)
                    )
                }
                "R" => {
                    let tr = wire::Ticketreq {
                        r#type: toks[1].parse::<i32>().unwrap() as u8,
                        authid: unhex(toks[2]),
                        authdom: unhex(toks[3]),
                        chal: unhex(toks[4]).try_into().unwrap(),
                        hostid: unhex(toks[5]),
                        uid: unhex(toks[6]),
                    };
                    let w = tr.encode();
                    let tr2 = wire::Ticketreq::decode(&w);
                    format!(
                        "R {} {} {} {} {} {} {} {}",
                        w.len(),
                        hex(&w),
                        tr2.r#type,
                        hex(&tr2.authid),
                        hex(&tr2.authdom),
                        hex(&tr2.chal),
                        hex(&tr2.hostid),
                        hex(&tr2.uid)
                    )
                }
                "A" => {
                    let a = wire::Authenticator {
                        num: toks[1].parse::<i32>().unwrap() as u8,
                        chal: unhex(toks[2]).try_into().unwrap(),
                        id: toks[3].parse::<u32>().unwrap(),
                    };
                    let key: Option<[u8; 7]> = if toks[4] == "-" {
                        None
                    } else {
                        Some(unhex(toks[4]).try_into().unwrap())
                    };
                    let w = a.encode(key.as_ref());
                    let a2 = wire::Authenticator::decode(&w, key.as_ref());
                    format!("A {} {} {} {} {}", w.len(), hex(&w), a2.num, hex(&a2.chal), a2.id)
                }
                "N" => format!("N {}", wire::nvcsum(&unhex(toks[1]))),
                "U" => {
                    let s = cap::enc64(&unhex(toks[1]));
                    format!("U {} {}", s.len(), hex(s.as_bytes()))
                }
                "H" => format!("H {}", hex(&cap::hmac_sha1(&unhex(toks[1]), &unhex(toks[2])))),
                "I" => {
                    let ai = wire::AuthInfo {
                        cuid: unhex(toks[1]),
                        suid: unhex(toks[2]),
                        cap: unhex(toks[3]),
                        secret: unhex(toks[4]),
                    };
                    let lim: usize = toks[5].parse().unwrap();
                    let mut buf = vec![0u8; lim];
                    match ai.encode_into(&mut buf) {
                        None => "I -".to_string(),
                        Some(n) => format!("I {n} {}", hex(&buf[..n])),
                    }
                }
                other => panic!("unexpected op: {other}"),
            };
            assert_eq!(got, expected, "mismatch on vector {lhs}");
            count += 1;
        }
        assert_eq!(count, 88);
    }

    #[test]
    fn hmac_sha1_long_keys_follow_rfc2202() {
        // RFC 2202 case 6: 80-byte key 0xaa
        assert_eq!(
            hex(&cap::hmac_sha1(
                b"Test Using Larger Than Block-Size Key - Hash Key First",
                &[0xaa; 80]
            )),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112"
        );
        // RFC 2202 case 7: 80-byte key 0xaa, 73-byte message
        assert_eq!(
            hex(&cap::hmac_sha1(
                b"Test Using Larger Than Block-Size Key and Larger Than One Block-Size Data",
                &[0xaa; 80]
            )),
            "e8e99d0f45237d786d6bbaa7965c7808bbff1a91"
        );
    }

    #[test]
    fn golden_donor_protocol_and_rpc_vectors_match() {
        use std::collections::BTreeMap;

        use crate::attr::{AttrList, match_attr};
        use crate::cap::SHA1_LEN;
        use crate::des::DES_KEY_LEN;
        use crate::env::Env;
        use crate::fs::{confirm_write_check, needkey_write_check};
        use crate::keyring::KeyRing;
        use crate::rpc::{
            CoreCtx, FsState, LogBuf, ctl_write, read_key_list, read_proto_list, rpc_read,
            rpc_write,
        };
        use crate::wire::{AUTH_TC, AUTH_TS, TICKETLEN, TICKREQLEN, Ticket, Ticketreq};

        struct ReplayEnv {
            rng: u32,
            caphash_ok: bool,
            last_caphash: Option<[u8; SHA1_LEN]>,
            as_online: bool,
            as_keys: BTreeMap<(String, String), [u8; DES_KEY_LEN]>,
        }

        impl ReplayEnv {
            fn new(seed: u32, caphash_ok: bool) -> Self {
                Self {
                    rng: if seed == 0 { 1 } else { seed },
                    caphash_ok,
                    last_caphash: None,
                    as_online: true,
                    as_keys: BTreeMap::new(),
                }
            }
        }

        impl Env for ReplayEnv {
            fn fill_random(&mut self, dst: &mut [u8]) {
                for b in dst.iter_mut() {
                    let mut x = self.rng;
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    self.rng = x;
                    *b = (x & 0xff) as u8;
                }
            }

            fn register_caphash(&mut self, hash: &[u8; SHA1_LEN]) -> bool {
                if !self.caphash_ok {
                    return false;
                }
                self.last_caphash = Some(*hash);
                true
            }

            fn get_as_tickets(
                &mut self,
                _authdom: &str,
                trbuf: &[u8; TICKREQLEN],
            ) -> Result<[u8; 2 * TICKETLEN], String> {
                if !self.as_online {
                    return Err("auth server unreachable".to_string());
                }
                let tr = Ticketreq::decode(trbuf);
                let dom = String::from_utf8_lossy(&tr.authdom).into_owned();
                let hostid = String::from_utf8_lossy(&tr.hostid).into_owned();
                let authid = String::from_utf8_lossy(&tr.authid).into_owned();
                let ckey = self
                    .as_keys
                    .get(&(dom.clone(), hostid))
                    .ok_or_else(|| "remote: unknown user".to_string())?;
                let skey = self
                    .as_keys
                    .get(&(dom, authid))
                    .ok_or_else(|| "remote: unknown user".to_string())?;
                let mut sess = [0u8; DES_KEY_LEN];
                for i in 0..DES_KEY_LEN {
                    sess[i] = tr.chal[i] ^ (0x5au8.wrapping_add((i as u8).wrapping_mul(17)));
                }
                let mut t = Ticket {
                    num: AUTH_TC,
                    chal: tr.chal,
                    cuid: tr.uid.clone(),
                    suid: tr.uid.clone(),
                    key: sess,
                };
                let mut out = [0u8; 2 * TICKETLEN];
                out[..TICKETLEN].copy_from_slice(&t.encode(Some(ckey)));
                t.num = AUTH_TS;
                out[TICKETLEN..2 * TICKETLEN].copy_from_slice(&t.encode(Some(skey)));
                Ok(out)
            }
        }

        let mut ring = KeyRing::new();
        let mut owner = "glenda".to_string();
        let mut askforkeys = true;
        let mut sflag = false;
        let mut debug = false;
        let mut seqnum = 0u32;
        let mut log = LogBuf::new();
        let mut last_err = String::new();
        let mut env = ReplayEnv::new(1, true);
        let mut fids: [Option<FsState>; 8] = std::array::from_fn(|_| None);

        let mut count = 0usize;
        for raw in include_str!("../tests/donor_proto.txt").lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (lhs, expected) = line.split_once(" | ").expect("vector separator");
            let toks: Vec<&str> = lhs.split_whitespace().collect();
            let got = match toks[0] {
                "ATTR_PARSE" => {
                    let s = String::from_utf8_lossy(&unhex(toks[1])).into_owned();
                    let a = AttrList::parse(&s);
                    format!(
                        "ATTR_PARSE {} {} {}",
                        hex(a.fmt_attrs().as_bytes()),
                        hex(a.fmt_names().as_bytes()),
                        i32::from(a.has_queries())
                    )
                }
                "ATTR_SET" => {
                    let mut a = AttrList::parse(&String::from_utf8_lossy(&unhex(toks[1])));
                    let b = AttrList::parse(&String::from_utf8_lossy(&unhex(toks[2])));
                    a.set_attrs(&b);
                    format!("ATTR_SET {}", hex(a.fmt_attrs().as_bytes()))
                }
                "ATTR_SORT" => {
                    let mut a = AttrList::parse(&String::from_utf8_lossy(&unhex(toks[1])));
                    a.sort();
                    format!("ATTR_SORT {}", hex(a.fmt_attrs().as_bytes()))
                }
                "ATTR_MATCH" => {
                    let p = AttrList::parse(&String::from_utf8_lossy(&unhex(toks[1])));
                    let a0 = AttrList::parse(&String::from_utf8_lossy(&unhex(toks[2])));
                    let a1 = if toks[3] == "-" {
                        None
                    } else {
                        Some(AttrList::parse(&String::from_utf8_lossy(&unhex(toks[3]))))
                    };
                    format!("ATTR_MATCH {}", i32::from(match_attr(&p, &a0, a1.as_ref())))
                }
                "RESET" => {
                    ring = KeyRing::new();
                    owner = toks[1].to_string();
                    askforkeys = toks[2] != "0";
                    sflag = toks[3] != "0";
                    debug = false;
                    seqnum = 0;
                    log = LogBuf::new();
                    last_err.clear();
                    env = ReplayEnv::new(toks[4].parse().unwrap(), toks[5] != "0");
                    fids = std::array::from_fn(|_| None);
                    "RESET ok".to_string()
                }
                "AS_ADD" => {
                    env.as_keys.insert(
                        (toks[1].to_string(), toks[2].to_string()),
                        des::passtokey(toks[3].as_bytes()),
                    );
                    "AS_ADD ok".to_string()
                }
                "AS_ONLINE" => {
                    env.as_online = toks[1] != "0";
                    "AS_ONLINE ok".to_string()
                }
                "CTL_W" => {
                    let s = String::from_utf8_lossy(&unhex(toks[1])).into_owned();
                    last_err.clear();
                    let mut vault = None;
                    let mut ctx = CoreCtx {
                        ring: &mut ring,
                        owner: &owner,
                        askforkeys,
                        sflag,
                        legacy: true,
                        debug: &mut debug,
                        seqnum: &mut seqnum,
                        log: &mut log,
                        last_err: &mut last_err,
                        env: &mut env,
                        vault: &mut vault,
                    };
                    match ctl_write(&mut ctx, &s, false) {
                        Ok(()) => "CTL_W ok".to_string(),
                        Err(e) => format!("CTL_W err {}", hex(e.as_bytes())),
                    }
                }
                "CTL_R" => {
                    let chunk: usize = toks[2].parse().unwrap();
                    let mut fss = FsState::new(toks[1].to_string());
                    let mut acc = Vec::new();
                    let mut nchunks = 0usize;
                    loop {
                        let mut buf = vec![0u8; chunk];
                        let n = read_key_list(&ring, &owner, askforkeys, &mut fss, &mut buf);
                        if n == 0 {
                            break;
                        }
                        nchunks += 1;
                        acc.extend_from_slice(&buf[..n]);
                    }
                    format!("CTL_R {nchunks} {}", hex(&acc))
                }
                "FID_OPEN" => {
                    let slot: usize = toks[1].parse().unwrap();
                    fids[slot] = Some(FsState::new(toks[2].to_string()));
                    "FID_OPEN ok".to_string()
                }
                "FID_CLOSE" => {
                    let slot: usize = toks[1].parse().unwrap();
                    fids[slot] = None;
                    "FID_CLOSE ok".to_string()
                }
                "RPC_W" => {
                    let slot: usize = toks[1].parse().unwrap();
                    let data = unhex(toks[2]);
                    let fss = fids[slot].as_mut().unwrap();
                    match rpc_write(fss, &data) {
                        Ok(cnt) => format!("RPC_W ok {cnt}"),
                        Err(e) => format!("RPC_W err {}", hex(e.as_bytes())),
                    }
                }
                "RPC_R" => {
                    let slot: usize = toks[1].parse().unwrap();
                    let cnt: usize = toks[2].parse().unwrap();
                    let mut buf = vec![0u8; cnt];
                    let mut vault = None;
                    let mut ctx = CoreCtx {
                        ring: &mut ring,
                        owner: &owner,
                        askforkeys,
                        sflag,
                        legacy: true,
                        debug: &mut debug,
                        seqnum: &mut seqnum,
                        log: &mut log,
                        last_err: &mut last_err,
                        env: &mut env,
                        vault: &mut vault,
                    };
                    let res = rpc_read(fids[slot].as_mut().unwrap(), &mut ctx, &mut buf);
                    let ch = env.last_caphash.take();
                    match res {
                        Ok(n) => {
                            let ch_hex = ch.map_or_else(|| "-".to_string(), |h| hex(&h));
                            format!("RPC_R ok {} {ch_hex}", hex(&buf[..n]))
                        }
                        Err(e) => format!("RPC_R err {}", hex(e.as_bytes())),
                    }
                }
                "RELAY" | "RELAY_CORRUPT" => {
                    let op = toks[0];
                    let src: usize = toks[1].parse().unwrap();
                    let dst: usize = toks[2].parse().unwrap();
                    let rcnt: usize = toks[3].parse().unwrap();
                    let wcnt: usize = toks[4].parse().unwrap();
                    let corrupt = op == "RELAY_CORRUPT";
                    let cidx: usize = if corrupt { toks[5].parse().unwrap() } else { 0 };
                    let cmask: u8 = if corrupt { toks[6].parse().unwrap() } else { 0 };
                    let mut rbuf = vec![0u8; rcnt];
                    let rres = {
                        let mut vault = None;
                        let mut ctx = CoreCtx {
                            ring: &mut ring,
                            owner: &owner,
                            askforkeys,
                            sflag,
                            legacy: true,
                            debug: &mut debug,
                            seqnum: &mut seqnum,
                            log: &mut log,
                            last_err: &mut last_err,
                            env: &mut env,
                            vault: &mut vault,
                        };
                        rpc_read(fids[src].as_mut().unwrap(), &mut ctx, &mut rbuf)
                    };
                    match rres {
                        Err(e) => format!("{op} rerr {}", hex(e.as_bytes())),
                        Ok(rn) => {
                            let rbytes = &rbuf[..rn];
                            if rbytes.len() >= 3 && &rbytes[..3] == b"ok " {
                                let mut wmsg = Vec::with_capacity(6 + rn - 3);
                                wmsg.extend_from_slice(b"write ");
                                wmsg.extend_from_slice(&rbytes[3..]);
                                if corrupt && cidx < rn - 3 {
                                    wmsg[6 + cidx] ^= cmask;
                                }
                                match rpc_write(fids[dst].as_mut().unwrap(), &wmsg) {
                                    Err(e) => format!(
                                        "{op} rok {} werr {}",
                                        hex(rbytes),
                                        hex(e.as_bytes())
                                    ),
                                    Ok(_) => {
                                        let mut dbuf = vec![0u8; wcnt];
                                        let mut vault = None;
                                        let mut ctx = CoreCtx {
                                            ring: &mut ring,
                                            owner: &owner,
                                            askforkeys,
                                            sflag,
                                            legacy: true,
                                            debug: &mut debug,
                                            seqnum: &mut seqnum,
                                            log: &mut log,
                                            last_err: &mut last_err,
                                            env: &mut env,
                                            vault: &mut vault,
                                        };
                                        match rpc_read(
                                            fids[dst].as_mut().unwrap(),
                                            &mut ctx,
                                            &mut dbuf,
                                        ) {
                                            Ok(dn) => format!(
                                                "{op} rok {} drok {}",
                                                hex(rbytes),
                                                hex(&dbuf[..dn])
                                            ),
                                            Err(e) => format!(
                                                "{op} rok {} drerr {}",
                                                hex(rbytes),
                                                hex(e.as_bytes())
                                            ),
                                        }
                                    }
                                }
                            } else {
                                format!("{op} rok {} norelay", hex(rbytes))
                            }
                        }
                    }
                }
                "CONFIRM_W" => {
                    let s = String::from_utf8_lossy(&unhex(toks[1])).into_owned();
                    match confirm_write_check(&s) {
                        Ok(()) => "CONFIRM_W ok".to_string(),
                        Err(e) => format!("CONFIRM_W err {}", hex(e.as_bytes())),
                    }
                }
                "NEEDKEY_W" => {
                    let s = String::from_utf8_lossy(&unhex(toks[1])).into_owned();
                    match needkey_write_check(&s) {
                        Ok(()) => "NEEDKEY_W ok".to_string(),
                        Err(e) => format!("NEEDKEY_W err {}", hex(e.as_bytes())),
                    }
                }
                "PROTO_R" => {
                    let chunk: usize = toks[1].parse().unwrap();
                    let mut fss = FsState::new("glenda".to_string());
                    let mut acc = Vec::new();
                    let mut nchunks = 0usize;
                    loop {
                        let mut buf = vec![0u8; chunk];
                        let n = read_proto_list(&mut fss, &mut buf, true);
                        if n == 0 {
                            break;
                        }
                        nchunks += 1;
                        acc.extend_from_slice(&buf[..n]);
                    }
                    format!("PROTO_R {nchunks} {}", hex(&acc))
                }
                "LOG_R" => {
                    let cnt: usize = toks[1].parse().unwrap();
                    let mut buf = vec![0u8; cnt];
                    match log.read_one(&mut buf) {
                        Ok(n) => format!("LOG_R ok {}", hex(&buf[..n])),
                        Err(e) => format!("LOG_R err {}", hex(e.as_bytes())),
                    }
                }
                other => panic!("unexpected op {other}"),
            };
            assert_eq!(got, expected, "mismatch on row {count}: {lhs}");
            count += 1;
        }
        assert_eq!(count, 512);
    }
}

#[cfg(test)]
mod noise_ik_tests {
    use crypto::cert::{
        CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, MeshCert, RoaringSet,
        SignedCrlHeader, hash_auth_domain,
    };
    use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

    use crate::env::Env;
    use crate::keyring::KeyRing;
    use crate::rpc::{CoreCtx, FsState, LogBuf, ctl_write, read_key_list, rpc_read, rpc_write};
    use crate::wire::{TICKETLEN, TICKREQLEN};

    const DOM: &str = "example.dom";
    const AUTHORITY_SEED: [u8; 32] = [0x11; 32];
    const CLIENT_SEED: [u8; 32] = [0x21; 32];
    const SERVER_SEED: [u8; 32] = [0x31; 32];
    const PSK: [u8; 32] = [0x41; 32];

    struct MeshEnv {
        rng: u32,
        files: std::collections::HashMap<String, Vec<u8>>,
        caphashes: Vec<[u8; 20]>,
    }

    impl MeshEnv {
        fn new() -> MeshEnv {
            MeshEnv {
                rng: 0x1234_5678,
                files: std::collections::HashMap::new(),
                caphashes: Vec::new(),
            }
        }
    }

    impl Env for MeshEnv {
        fn fill_random(&mut self, dst: &mut [u8]) {
            for byte in dst.iter_mut() {
                let mut x = self.rng;
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                self.rng = x;
                *byte = (x & 0xff) as u8;
            }
        }
        fn register_caphash(&mut self, hash: &[u8; 20]) -> bool {
            self.caphashes.push(*hash);
            true
        }
        fn get_as_tickets(
            &mut self,
            _authdom: &str,
            _trbuf: &[u8; TICKREQLEN],
        ) -> Result<[u8; 2 * TICKETLEN], String> {
            Err("no auth server".to_string())
        }
        fn now_secs(&self) -> u32 {
            1
        }
        fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.files.get(path).cloned().ok_or_else(|| format!("{path}: not found"))
        }
        fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
            self.files.insert(path.to_string(), data.to_vec());
            Ok(())
        }
    }

    struct Ctx {
        ring: KeyRing,
        env: MeshEnv,
        debug: bool,
        seqnum: u32,
        log: LogBuf,
        last_err: String,
    }

    impl Ctx {
        fn new() -> Ctx {
            Ctx {
                ring: KeyRing::new(),
                env: MeshEnv::new(),
                debug: false,
                seqnum: 0,
                log: LogBuf::new(),
                last_err: String::new(),
            }
        }

        fn with<R>(&mut self, f: impl FnOnce(&mut CoreCtx<'_, MeshEnv>) -> R) -> R {
            let mut vault = None;
            let mut ctx = CoreCtx {
                ring: &mut self.ring,
                owner: "glenda",
                askforkeys: false,
                sflag: false,
                legacy: false,
                debug: &mut self.debug,
                seqnum: &mut self.seqnum,
                log: &mut self.log,
                last_err: &mut self.last_err,
                env: &mut self.env,
                vault: &mut vault,
            };
            f(&mut ctx)
        }

        fn ctl(&mut self, line: &str) {
            self.with(|ctx| ctl_write(ctx, line, false).expect("the ctl line parses"));
        }

        fn rpc(&mut self, fss: &mut FsState, line: &[u8]) -> Vec<u8> {
            let mut out = [0u8; 4096];
            let n = self.with(|ctx| {
                rpc_write(fss, line).expect("the rpc write fits");
                rpc_read(fss, ctx, &mut out).expect("the rpc read fits")
            });
            out[..n].to_vec()
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn authority_pub_hex() -> String {
        hex(&DalekEd25519.pubkey_from_seed(&AUTHORITY_SEED))
    }

    fn cert_hex(seed: [u8; 32], serial: u32, uid: u32) -> String {
        cert_hex_flags(seed, serial, uid, CertFlags::NODE)
    }

    fn cert_hex_flags(seed: [u8; 32], serial: u32, uid: u32, flags: u8) -> String {
        let pubkey = X25519.pubkey_from_secret(&seed);
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = flags;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.groups_mask_le = 3u64.to_le_bytes();
        cert.domain_hash = hash_auth_domain(DOM);
        cert.node_id = node_id_from_pubkey(&pubkey);
        cert.static_x25519_pub = pubkey;
        cert.sign_in_place(&DalekEd25519, &AUTHORITY_SEED);
        hex(&cert.to_bytes())
    }

    fn node_hex(seed: [u8; 32]) -> String {
        hex(&node_id_from_pubkey(&X25519.pubkey_from_secret(&seed)))
    }

    fn add_mesh_keys(ctx: &mut Ctx) {
        ctx.ctl(&format!(
            "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
            authority_pub_hex()
        ));
        ctx.ctl(&format!(
            "key proto=mesh_id role=client dom={DOM} !priv={} cert={}",
            hex(&CLIENT_SEED),
            cert_hex(CLIENT_SEED, 9, 1001)
        ));
        ctx.ctl(&format!(
            "key proto=mesh_id role=server dom={DOM} !priv={}",
            hex(&SERVER_SEED)
        ));
        ctx.ctl(&format!(
            "key proto=mesh_peer dom={DOM} node={} rs={} !psk={}",
            node_hex(SERVER_SEED),
            hex(&X25519.pubkey_from_secret(&SERVER_SEED)),
            hex(&PSK)
        ));
        ctx.ctl(&format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&PSK)));
    }

    fn strip<'a>(bytes: &'a [u8], prefix: &[u8]) -> &'a [u8] {
        bytes.strip_prefix(prefix).expect("the rpc reply carries its prefix")
    }

    fn run_handshake(ctx: &mut Ctx) -> (Vec<u8>, Vec<u8>) {
        let mut client = FsState::new("glenda".to_string());
        let mut server = FsState::new("glenda".to_string());

        assert_eq!(
            ctx.rpc(
                &mut client,
                format!(
                    "start proto=noise_ik role=client dom={DOM} node={}",
                    node_hex(SERVER_SEED)
                )
                .as_bytes()
            ),
            b"ok"
        );
        let msg1 = ctx.rpc(&mut client, b"read");
        let msg1 = strip(&msg1, b"ok write ").to_vec();

        assert_eq!(
            ctx.rpc(
                &mut server,
                format!("start proto=noise_ik role=server dom={DOM}").as_bytes()
            ),
            b"ok"
        );
        let mut write1 = b"write ".to_vec();
        write1.extend_from_slice(&msg1);
        assert_eq!(ctx.rpc(&mut server, &write1), b"ok");
        let msg2 = ctx.rpc(&mut server, b"read");
        let msg2 = strip(&msg2, b"ok write ").to_vec();
        let mut write2 = b"write ".to_vec();
        write2.extend_from_slice(&msg2);
        assert_eq!(ctx.rpc(&mut client, &write2), b"ok");

        let client_done = ctx.rpc(&mut client, b"read");
        let server_done = ctx.rpc(&mut server, b"read");
        (client_done, server_done)
    }

    #[test]
    fn factotum_ctl_never_echoes_bang_prefixed_private_fields() {
        let mut ctx = Ctx::new();
        ctx.ctl(&format!(
            "key proto=mesh_id dom={DOM} !priv={} !psk={}",
            hex(&CLIENT_SEED),
            hex(&PSK)
        ));
        let mut fss = FsState::new("glenda".to_string());
        let mut out = [0u8; 4096];
        let n = crate::rpc::read_key_list(&ctx.ring, "glenda", false, &mut fss, &mut out);
        let text = String::from_utf8_lossy(&out[..n]);
        assert!(text.contains("!priv?"), "the private seed is named, not echoed: {text}");
        assert!(text.contains("!psk?"), "the psk is named, not echoed: {text}");
        assert!(!text.contains(&hex(&CLIENT_SEED)), "the private seed never appears");
        assert!(!text.contains(&hex(&PSK)), "the psk never appears");
    }

    #[test]
    fn factotum_noise_ik_start_without_dom_takes_the_one_mesh_id_domain() {
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        let start = format!("start proto=noise_ik role=client node={}", node_hex(SERVER_SEED));
        let mut client = FsState::new("glenda".to_string());
        assert_eq!(ctx.rpc(&mut client, start.as_bytes()), b"ok", "one domain: it is chosen");
        let msg1 = ctx.rpc(&mut client, b"read");
        assert!(msg1.starts_with(b"ok write "), "Message 1 follows: {msg1:?}");

        ctx.ctl(&format!("key proto=mesh_id role=client dom=other.dom !priv={}", hex(&SERVER_SEED)));
        let mut client = FsState::new("glenda".to_string());
        let refused = ctx.rpc(&mut client, start.as_bytes());
        assert_ne!(refused, b"ok", "two domains: no guess");
        assert!(
            String::from_utf8_lossy(&refused).contains("dom not specified"),
            "the refusal names the missing dom: {refused:?}"
        );
    }

    #[test]
    fn factotum_noise_ik_client_and_server_rpc_exchange() {
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        let (client_done, server_done) = run_handshake(&mut ctx);
        assert!(client_done.starts_with(b"ok done "), "the client finishes: {client_done:?}");
        assert!(server_done.starts_with(b"ok done "), "the server finishes: {server_done:?}");
        assert_eq!(
            &client_done[8..72],
            &server_done[8..72],
            "both ends derive the same S_session and cap token"
        );
        assert_eq!(
            &client_done[72..88],
            &node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER_SEED)),
            "the client's peer node id is the server"
        );
        assert_eq!(
            &server_done[72..88],
            &node_id_from_pubkey(&X25519.pubkey_from_secret(&CLIENT_SEED)),
            "the server's peer node id is the client"
        );
        assert_eq!(client_done.len(), 8 + 80, "the client's done is unchanged");
        assert_eq!(server_done.len(), 8 + crate::proto::noise_ik::SERVER_DONE_LEN);
        let grant = &server_done[88..];
        assert_eq!(&grant[0..4], &1001u32.to_le_bytes(), "the principal");
        assert_eq!(&grant[4..8], &9u32.to_le_bytes(), "the leaf serial");
        assert_eq!(&grant[8..16], &[0u8; 8], "no delegated parent");
        assert_eq!(&grant[16..24], &3u64.to_le_bytes(), "the groups");
        assert_eq!(&grant[24..26], &1u16.to_le_bytes(), "the CA epoch");
        assert_eq!(grant[26], CertFlags::NODE, "the caller's certificate flags");
    }

    /// A client start beside a machine `mesh_id` is the logged-in user's
    /// (`user=`, as login tags it): an `MAEAD` mount is the user's.
    #[test]
    fn factotum_noise_ik_client_prefers_the_logged_in_users_mesh_id() {
        const USER_SEED: [u8; 32] = [0x55; 32];
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        ctx.ctl(&format!(
            "key proto=mesh_id role=client dom={DOM} user=ada !priv={} cert={}",
            hex(&USER_SEED),
            cert_hex_flags(USER_SEED, 21, 2001, CertFlags::NODE | CertFlags::USER)
        ));
        let (client_done, server_done) = run_handshake(&mut ctx);
        assert!(client_done.starts_with(b"ok done "), "{client_done:?}");
        assert_eq!(
            &server_done[72..88],
            &node_id_from_pubkey(&X25519.pubkey_from_secret(&USER_SEED)),
            "the server saw the user's key, not the machine's listed first"
        );
        assert_eq!(&server_done[88..92], &2001u32.to_le_bytes(), "the user's principal");
    }

    /// Drive the Noise client/server RPC through Msg1 and return the
    /// server's reply text (the CRL refusal rides here).  Client and server
    /// share one ring, so a CRL that refuses the client's own certificate
    /// (or a dial) refuses at the client's `start`: that reply is returned.
    fn noise_server_refusal(ctx: &mut Ctx) -> String {
        let mut client = FsState::new("glenda".to_string());
        let mut server = FsState::new("glenda".to_string());
        let started = ctx.rpc(
            &mut client,
            format!("start proto=noise_ik role=client dom={DOM} node={}", node_hex(SERVER_SEED))
                .as_bytes(),
        );
        if started != b"ok" {
            return String::from_utf8_lossy(&started).into_owned();
        }
        let msg1 = ctx.rpc(&mut client, b"read");
        let msg1 = strip(&msg1, b"ok write ").to_vec();
        assert_eq!(
            ctx.rpc(
                &mut server,
                format!("start proto=noise_ik role=server dom={DOM}").as_bytes()
            ),
            b"ok"
        );
        let mut write1 = b"write ".to_vec();
        write1.extend_from_slice(&msg1);
        let reply = ctx.rpc(&mut server, &write1);
        String::from_utf8_lossy(&reply).into_owned()
    }

    #[test]
    fn factotum_noise_ik_discovers_peer_cert_and_enforces_roaring_crl() {
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        // The client's certificate serial 9 is revoked inline (the same
        // RoaringSet the file form decodes).
        ctx.ctl(&format!("key proto=mesh_crl dom={DOM} serials=9 floor=0"));
        let text = noise_server_refusal(&mut ctx);
        assert!(
            text.contains("certificate refused") && text.contains("RevokedSerial(9)"),
            "the CRL revokes the client certificate: {text}"
        );
    }

    #[test]
    fn factotum_mesh_beacon_signs_and_verifies_against_the_crl() {
        use crate::proto::mesh_beacon::{BEACON_LEN, BEACON_TBS_LEN};
        let mut ctx = Ctx::new();
        let sign_seed = [0x51u8; 32];
        let sign_pub = DalekEd25519.pubkey_from_seed(&sign_seed);
        ctx.ctl(&format!(
            "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
            authority_pub_hex()
        ));
        ctx.ctl(&format!(
            "key proto=mesh_id dom={DOM} !priv={} !sign={}",
            hex(&CLIENT_SEED),
            hex(&sign_seed)
        ));
        ctx.ctl(&format!(
            "key proto=mesh_peer dom={DOM} node={} sign={} cert={}",
            node_hex(CLIENT_SEED),
            hex(&sign_pub),
            cert_hex(CLIENT_SEED, 9, 1001)
        ));

        let mut tbs = [0u8; BEACON_TBS_LEN];
        tbs[0..6].copy_from_slice(b"R9MSH1");
        tbs[6..8].copy_from_slice(&1u16.to_le_bytes());
        tbs[8..10].copy_from_slice(&1u16.to_le_bytes());
        tbs[10..18].copy_from_slice(&7u64.to_le_bytes());
        tbs[18..34].copy_from_slice(&node_id_from_pubkey(&X25519.pubkey_from_secret(&CLIENT_SEED)));
        tbs[34..50].copy_from_slice(&hash_auth_domain(DOM));
        tbs[90..94].copy_from_slice(&9u32.to_le_bytes());
        tbs[94] = 4;

        let mut signer = FsState::new("glenda".to_string());
        assert_eq!(
            ctx.rpc(
                &mut signer,
                format!("start proto=mesh_beacon_sign dom={DOM}").as_bytes()
            ),
            b"ok"
        );
        let mut write = b"write ".to_vec();
        write.extend_from_slice(&tbs);
        assert_eq!(ctx.rpc(&mut signer, &write), b"ok");
        let read_sig = ctx.rpc(&mut signer, b"read");
        let sig = strip(&read_sig, b"ok done ");
        assert_eq!(sig.len(), 64, "one Ed25519 signature");

        let mut frame = [0u8; BEACON_LEN];
        frame[..BEACON_TBS_LEN].copy_from_slice(&tbs);
        frame[BEACON_TBS_LEN..].copy_from_slice(&sig);
        let mut verifier = FsState::new("glenda".to_string());
        assert_eq!(
            ctx.rpc(
                &mut verifier,
                format!("start proto=mesh_beacon_verify dom={DOM} node={}", node_hex(CLIENT_SEED))
                    .as_bytes()
            ),
            b"ok"
        );
        let mut wire = b"write ".to_vec();
        wire.extend_from_slice(&frame);
        assert_eq!(ctx.rpc(&mut verifier, &wire), b"ok");
        assert_eq!(ctx.rpc(&mut verifier, b"read"), b"ok done ok");

        ctx.ctl(&format!("key proto=mesh_crl dom={DOM} serials=9 floor=0"));
        let mut revoked = FsState::new("glenda".to_string());
        assert_eq!(
            ctx.rpc(
                &mut revoked,
                format!("start proto=mesh_beacon_verify dom={DOM} node={}", node_hex(CLIENT_SEED))
                    .as_bytes()
            ),
            b"ok"
        );
        assert_eq!(ctx.rpc(&mut revoked, &wire), b"ok");
        assert_eq!(ctx.rpc(&mut revoked, b"read"), b"ok done revoked");
    }

    #[test]
    fn factotum_noise_ik_loads_a_signed_crl_file_and_revokes() {
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        // The exact bytes `domctl pack-crl` writes: a signed 144-byte
        // header followed by the two Roaring bodies.
        let serials = RoaringSet::from_values([9u32]).to_bytes();
        let uids = RoaringSet::from_values([]).to_bytes();
        let header = SignedCrlHeader::sign_at_epoch(
            &DalekEd25519,
            &AUTHORITY_SEED,
            1,
            2,
            0,
            5,
            &hash_auth_domain(DOM),
            &serials,
            &uids,
        );
        let mut raw = header.to_bytes().to_vec();
        raw.extend_from_slice(&serials);
        raw.extend_from_slice(&uids);
        let path = "/n/dom/example.dom/revoked.roar";
        ctx.env.files.insert(path.to_string(), raw);
        ctx.ctl(&format!("key proto=mesh_crl dom={DOM} path={path}"));
        let text = noise_server_refusal(&mut ctx);
        assert!(
            text.contains("own certificate refused") && text.contains("RevokedSerial(9)"),
            "the signed CRL file revokes the client certificate: {text}"
        );
    }

    #[test]
    fn factotum_mesh_crl_fails_closed_on_missing_or_corrupt_file_and_disabled_keys_are_refused() {
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);

        // Missing CRL file configured via `path=` must fail closed, never admit!
        ctx.ctl(&format!("key proto=mesh_crl dom={DOM} path=/n/dom/example.dom/missing.roar"));
        let missing_reply = noise_server_refusal(&mut ctx);
        assert!(
            missing_reply.starts_with("error "),
            "missing CRL file must fail closed: {missing_reply}"
        );

        // Corrupt/tampered CRL file must also fail closed!
        ctx.env.files.insert(
            "/n/dom/example.dom/missing.roar".to_string(),
            b"R9CRcorrupted-crl-payload".to_vec(),
        );
        let corrupt_reply = noise_server_refusal(&mut ctx);
        assert!(
            corrupt_reply.starts_with("error "),
            "corrupt CRL file must fail closed: {corrupt_reply}"
        );

        // Disabled mesh_id key must not be selected by find_key!
        let mut disabled_ctx = Ctx::new();
        disabled_ctx.ctl(&format!(
            "key proto=mesh_id role=server dom={DOM} disabled=by.admin !priv={}",
            hex(&SERVER_SEED)
        ));
        let mut server = FsState::new("glenda".to_string());
        let start = disabled_ctx.rpc(
            &mut server,
            format!("start proto=noise_ik role=server dom={DOM}").as_bytes(),
        );
        assert!(
            start.starts_with(b"error "),
            "disabled mesh_id must be refused: {}",
            String::from_utf8_lossy(&start)
        );
    }

    #[test]
    fn factotum_mesh_beacon_binds_cert_serial_and_node_id() {
        use crate::proto::mesh_beacon::{BEACON_LEN, BEACON_TBS_LEN};
        let mut ctx = Ctx::new();
        let sign_seed = [0x51u8; 32];
        let sign_pub = DalekEd25519.pubkey_from_seed(&sign_seed);
        ctx.ctl(&format!(
            "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
            authority_pub_hex()
        ));
        ctx.ctl(&format!(
            "key proto=mesh_id dom={DOM} !priv={} !sign={}",
            hex(&CLIENT_SEED),
            hex(&sign_seed)
        ));
        ctx.ctl(&format!(
            "key proto=mesh_peer dom={DOM} node={} sign={} cert={}",
            node_hex(CLIENT_SEED),
            hex(&sign_pub),
            cert_hex(CLIENT_SEED, 9, 1001)
        ));

        // First: even with an EMPTY CRL, forging cert_serial = 999 (!= cert.serial_id() == 9)
        // must be rejected as "bad" (previously returned "ok done ok"!).
        let mut tbs = [0u8; BEACON_TBS_LEN];
        tbs[0..6].copy_from_slice(b"R9MSH1");
        tbs[6..8].copy_from_slice(&1u16.to_le_bytes());
        tbs[8..10].copy_from_slice(&1u16.to_le_bytes());
        tbs[10..18].copy_from_slice(&7u64.to_le_bytes());
        tbs[18..34].copy_from_slice(&node_id_from_pubkey(&X25519.pubkey_from_secret(&CLIENT_SEED)));
        tbs[34..50].copy_from_slice(&hash_auth_domain(DOM));
        tbs[90..94].copy_from_slice(&999u32.to_le_bytes());
        tbs[94] = 4;

        let mut signer = FsState::new("glenda".to_string());
        assert_eq!(
            ctx.rpc(&mut signer, format!("start proto=mesh_beacon_sign dom={DOM}").as_bytes()),
            b"ok"
        );
        let mut write = b"write ".to_vec();
        write.extend_from_slice(&tbs);
        assert_eq!(ctx.rpc(&mut signer, &write), b"ok");
        let sig = strip(&ctx.rpc(&mut signer, b"read"), b"ok done ").to_vec();

        let mut frame = [0u8; BEACON_LEN];
        frame[..BEACON_TBS_LEN].copy_from_slice(&tbs);
        frame[BEACON_TBS_LEN..].copy_from_slice(&sig);

        let mut verifier = FsState::new("glenda".to_string());
        assert_eq!(
            ctx.rpc(
                &mut verifier,
                format!("start proto=mesh_beacon_verify dom={DOM} node={}", node_hex(CLIENT_SEED))
                    .as_bytes()
            ),
            b"ok"
        );
        let mut wire = b"write ".to_vec();
        wire.extend_from_slice(&frame);
        assert_eq!(ctx.rpc(&mut verifier, &wire), b"ok");
        assert_eq!(
            ctx.rpc(&mut verifier, b"read"),
            b"ok done bad",
            "mismatched cert_serial vs bound cert must be rejected"
        );

        // Principal UID revocation on bound cert must return "revoked" even if serial is not revoked.
        tbs[90..94].copy_from_slice(&9u32.to_le_bytes());
        let mut signer2 = FsState::new("glenda".to_string());
        assert_eq!(
            ctx.rpc(&mut signer2, format!("start proto=mesh_beacon_sign dom={DOM}").as_bytes()),
            b"ok"
        );
        let mut write2 = b"write ".to_vec();
        write2.extend_from_slice(&tbs);
        assert_eq!(ctx.rpc(&mut signer2, &write2), b"ok");
        let sig2 = strip(&ctx.rpc(&mut signer2, b"read"), b"ok done ").to_vec();
        frame[..BEACON_TBS_LEN].copy_from_slice(&tbs);
        frame[BEACON_TBS_LEN..].copy_from_slice(&sig2);

        ctx.ctl(&format!("key proto=mesh_crl dom={DOM} uids=1001 floor=0"));
        let mut uid_verifier = FsState::new("glenda".to_string());
        assert_eq!(
            ctx.rpc(
                &mut uid_verifier,
                format!("start proto=mesh_beacon_verify dom={DOM} node={}", node_hex(CLIENT_SEED))
                    .as_bytes()
            ),
            b"ok"
        );
        let mut wire2 = b"write ".to_vec();
        wire2.extend_from_slice(&frame);
        assert_eq!(ctx.rpc(&mut uid_verifier, &wire2), b"ok");
        assert_eq!(
            ctx.rpc(&mut uid_verifier, b"read"),
            b"ok done revoked",
            "revoked principal UID on bound cert must return revoked"
        );
    }

    #[test]
    fn factotum_noise_ik_rejects_certless_peer_and_randomizes_cap_token() {
        // Cert-less client must be refused by noise_ik server (cannot bypass cert verification).
        let mut ctx = Ctx::new();
        ctx.ctl(&format!(
            "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
            authority_pub_hex()
        ));
        ctx.ctl(&format!(
            "key proto=mesh_id role=client dom={DOM} !priv={}",
            hex(&CLIENT_SEED)
        ));
        ctx.ctl(&format!(
            "key proto=mesh_id role=server dom={DOM} !priv={}",
            hex(&SERVER_SEED)
        ));
        ctx.ctl(&format!(
            "key proto=mesh_peer dom={DOM} node={} rs={} !psk={}",
            node_hex(SERVER_SEED),
            hex(&X25519.pubkey_from_secret(&SERVER_SEED)),
            hex(&PSK)
        ));
        ctx.ctl(&format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&PSK)));
        let reply = noise_server_refusal(&mut ctx);
        assert!(
            reply.contains("no certificate"),
            "server must refuse certless peer: {reply}"
        );

        // Two handshakes must produce distinct, unpredictable cap_tokens (not static 0x42 key).
        let mut ctx2 = Ctx::new();
        add_mesh_keys(&mut ctx2);
        let (done1, _) = run_handshake(&mut ctx2);
        let (done2, _) = run_handshake(&mut ctx2);
        assert_ne!(
            &done1[40..72],
            &done2[40..72],
            "cap_token must not be a static predictable MAC"
        );

        // Toosmall on read must not advance noise_ik state machine.
        let mut client = FsState::new("glenda".to_string());
        assert_eq!(
            ctx2.rpc(
                &mut client,
                format!(
                    "start proto=noise_ik role=client dom={DOM} node={}",
                    node_hex(SERVER_SEED)
                )
                .as_bytes()
            ),
            b"ok"
        );
        let mut tiny = [0u8; 64];
        let n = ctx2.with(|c| {
            rpc_write(&mut client, b"read").expect("rpc write");
            rpc_read(&mut client, c, &mut tiny).expect("rpc read")
        });
        assert!(
            tiny[..n].starts_with(b"toosmall "),
            "short read must return toosmall: {:?}",
            String::from_utf8_lossy(&tiny[..n])
        );
        let msg1 = ctx2.rpc(&mut client, b"read");
        assert!(
            msg1.starts_with(b"ok write "),
            "retry with large buffer must still yield Msg1"
        );
    }

    #[test]
    fn a_mesh_domain_is_never_a_ticket_domain() {
        use crate::attr::AttrList;
        use crate::des;
        use crate::proto::{ProtoKind, p9sk1};
        use crate::rpc::RpcOutcome;
        use crate::wire::{AUTH_TREQ, Ticketreq};

        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        let err = ctx
            .with(|c| ctl_write(c, &format!("key proto=p9sk1 dom={DOM} user=bootes !password=pw"), false))
            .unwrap_err();
        assert!(err.contains("is a mesh domain"), "{err}");

        // Defence in depth: a colliding key planted past ctl is still refused.
        ctx.ring.replace_key(
            ProtoKind::P9Sk1,
            AttrList::parse(&format!("proto=p9sk1 dom={DOM} user=bootes")),
            AttrList::parse("!password=pw"),
            Some(des::passtokey(b"pw")),
            false,
        );
        let mut srv = FsState::new("glenda".to_string());
        srv.attr = AttrList::parse("proto=p9sk1 role=server");
        assert!(matches!(ctx.with(|c| p9sk1::init(&mut srv, c)), RpcOutcome::Failure));
        assert!(srv.err.contains("is a mesh domain"), "{}", srv.err);

        let mut cli = FsState::new("glenda".to_string());
        cli.attr = AttrList::parse("proto=p9sk1 role=client");
        assert!(matches!(ctx.with(|c| p9sk1::init(&mut cli, c)), RpcOutcome::Ok));
        let mut chal = [0u8; 8];
        assert!(matches!(p9sk1::read(&mut cli, &mut chal), RpcOutcome::OkBytes(8)));
        let tr = Ticketreq {
            r#type: AUTH_TREQ,
            authid: b"bootes".to_vec(),
            authdom: DOM.as_bytes().to_vec(),
            chal: [7u8; 8],
            hostid: Vec::new(),
            uid: Vec::new(),
        };
        let ret = ctx.with(|c| p9sk1::write(&mut cli, c, &tr.encode()));
        assert!(matches!(ret, RpcOutcome::Failure));
        assert!(cli.err.contains("is a mesh domain"), "{}", cli.err);
    }

    #[test]
    fn a_ticket_domain_refuses_mesh_keys_until_its_p9sk1_keys_go() {
        let mut ctx = Ctx::new();
        ctx.ctl(&format!("key proto=p9sk1 dom={DOM} user=bootes !password=pw"));
        let mesh_ca = format!("key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}", authority_pub_hex());
        let err = ctx.with(|c| ctl_write(c, &mesh_ca, false)).unwrap_err();
        assert!(err.contains("carries legacy p9sk1 keys"), "{err}");
        ctx.ctl(&format!("delkey proto=p9sk1 dom={DOM}"));
        ctx.ctl(&mesh_ca);
        ctx.ctl("key proto=p9sk1 dom=DEMO-legacy user=bootes !password=pw");
    }

    const USERS: &str = "1001:alice::\n1002:bob::\ng0:staff::alice\ng1:ops::\n";

    /// Replace the client's mesh_id with a certificate of `flags` for `uid`.
    fn client_cert(ctx: &mut Ctx, uid: u32, flags: u8) {
        ctx.ctl(&format!("delkey proto=mesh_id role=client dom={DOM}"));
        ctx.ctl(&format!(
            "key proto=mesh_id role=client dom={DOM} !priv={} cert={}",
            hex(&CLIENT_SEED),
            cert_hex_flags(CLIENT_SEED, 9, uid, flags)
        ));
    }

    fn publish_users(ctx: &mut Ctx, body: &str, seq: u64) {
        use crypto::userdir::SignedUsersHeader;
        let sig =
            SignedUsersHeader::sign(&DalekEd25519, &AUTHORITY_SEED, 1, seq, DOM, body.as_bytes());
        ctx.env.files.insert("/n/dom/users".to_string(), body.as_bytes().to_vec());
        ctx.env.files.insert("/n/dom/users.sig".to_string(), sig.to_bytes().to_vec());
    }

    /// The full handshake with `server_start`: the server's fid and its done
    /// reply, or the refusal text.
    fn login(ctx: &mut Ctx, server_start: &str) -> Result<(FsState, Vec<u8>), String> {
        let mut client = FsState::new("glenda".to_string());
        let mut server = FsState::new("glenda".to_string());
        let start =
            format!("start proto=noise_ik role=client dom={DOM} node={}", node_hex(SERVER_SEED));
        assert_eq!(ctx.rpc(&mut client, start.as_bytes()), b"ok");
        let msg1 = ctx.rpc(&mut client, b"read");
        let msg1 = strip(&msg1, b"ok write ").to_vec();
        let reply = ctx.rpc(&mut server, server_start.as_bytes());
        if reply != b"ok" {
            return Err(String::from_utf8_lossy(&reply).into_owned());
        }
        let mut write1 = b"write ".to_vec();
        write1.extend_from_slice(&msg1);
        let reply = ctx.rpc(&mut server, &write1);
        if reply != b"ok" {
            return Err(String::from_utf8_lossy(&reply).into_owned());
        }
        let _msg2 = ctx.rpc(&mut server, b"read");
        let done = ctx.rpc(&mut server, b"read");
        Ok((server, done))
    }

    fn server_start(need: &str) -> String {
        format!("start proto=noise_ik role=server dom={DOM}{need}")
    }

    #[test]
    fn noise_ik_user_login_fills_authinfo_from_the_directory() {
        use crate::wire::AuthInfo;
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        client_cert(&mut ctx, 1001, CertFlags::NODE | CertFlags::USER);
        ctx.ctl(&format!("key proto=mesh_users dom={DOM} path=/n/dom/users"));
        publish_users(&mut ctx, USERS, 3);

        let (mut server, done) = login(&mut ctx, &server_start(" need=user")).expect("login");
        assert!(done.starts_with(b"ok done "), "{done:?}");
        assert_eq!(
            done.len(),
            8 + crate::proto::noise_ik::SERVER_DONE_LEN,
            "the done grant stays byte-compatible"
        );
        let raw = ctx.rpc(&mut server, b"authinfo");
        let (ai, _) = AuthInfo::decode(strip(&raw, b"ok ")).expect("authinfo");
        assert_eq!(ai.cuid, b"alice");
        assert_eq!(ai.suid, b"alice");
        assert_eq!(ai.secret, &done[8..40], "the secret is the session secret");
        let cap = String::from_utf8(ai.cap.clone()).unwrap();
        assert!(cap.starts_with("glenda@alice@"), "{cap}");
        assert_eq!(ctx.env.caphashes.len(), 1, "the cap hash reaches #¤/caphash");
        let attr = String::from_utf8(ctx.rpc(&mut server, b"attr")).unwrap();
        assert!(attr.contains("peeruid=1001") && attr.contains("peeruser=alice"), "{attr}");
        assert!(attr.contains("peergroups=staff,ops"), "mask 3 names both groups: {attr}");
        let users = ctx.ring.keys().iter().find(|k| k.proto == crate::proto::ProtoKind::MeshUsers);
        assert_eq!(users.unwrap().attr.find_val("seq"), Some("3"), "the accepted seq is kept");
    }

    #[test]
    fn an_unlisted_user_is_its_decimal_uid_but_cannot_log_in() {
        use crate::wire::AuthInfo;
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        client_cert(&mut ctx, 4011, CertFlags::NODE | CertFlags::USER);
        ctx.ctl(&format!("key proto=mesh_users dom={DOM} path=/n/dom/users"));
        publish_users(&mut ctx, USERS, 1);

        let (mut server, _) = login(&mut ctx, &server_start("")).expect("mesh access");
        let raw = ctx.rpc(&mut server, b"authinfo");
        let (ai, _) = AuthInfo::decode(strip(&raw, b"ok ")).expect("authinfo");
        assert_eq!(ai.cuid, b"4011");
        assert_eq!(ai.suid, b"4011");

        let err = login(&mut ctx, &server_start(" need=user")).expect_err("refused");
        assert!(err.contains("uid 4011 has no directory entry"), "{err}");
    }

    #[test]
    fn need_user_refuses_a_node_certificate_and_node_peers_get_no_authinfo() {
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        let err = login(&mut ctx, &server_start(" need=user")).expect_err("refused");
        assert!(err.contains("need=user refuses a node certificate"), "{err}");
        client_cert(&mut ctx, 0, CertFlags::NODE | CertFlags::USER);
        let err = login(&mut ctx, &server_start(" need=user")).expect_err("uid 0 refused");
        assert!(err.contains("node certificate (uid 0)"), "{err}");

        client_cert(&mut ctx, 1001, CertFlags::NODE);
        let (mut server, done) = login(&mut ctx, &server_start("")).expect("node channel");
        assert!(done.starts_with(b"ok done "));
        assert_eq!(ctx.rpc(&mut server, b"authinfo"), b"error no authinfo available");
        assert!(ctx.env.caphashes.is_empty());
        let mut fss = FsState::new("glenda".to_string());
        let start = format!("start proto=noise_ik role=client dom={DOM} need=user");
        let reply = ctx.rpc(&mut fss, start.as_bytes());
        assert!(String::from_utf8_lossy(&reply).contains("is not a server need"));
    }

    #[test]
    fn a_tampered_or_rolled_back_directory_fails_closed() {
        let mut ctx = Ctx::new();
        add_mesh_keys(&mut ctx);
        client_cert(&mut ctx, 1001, CertFlags::NODE | CertFlags::USER);
        ctx.ctl(&format!("key proto=mesh_users dom={DOM} path=/n/dom/users"));
        publish_users(&mut ctx, USERS, 5);
        assert!(login(&mut ctx, &server_start("")).is_ok());

        publish_users(&mut ctx, USERS, 4);
        let err = login(&mut ctx, &server_start("")).expect_err("rollback refused");
        assert!(err.contains("older than accepted seq 5"), "{err}");

        publish_users(&mut ctx, USERS, 6);
        ctx.env.files.insert("/n/dom/users".to_string(), b"1001:mallory::\n".to_vec());
        let err = login(&mut ctx, &server_start("")).expect_err("tamper refused");
        assert!(err.contains("users directory refused"), "{err}");

        ctx.env.files.remove("/n/dom/users.sig");
        let err = login(&mut ctx, &server_start("")).expect_err("missing sig refused");
        assert!(err.contains("users read failed"), "{err}");
    }

    fn vault_bytes(lines: &str, pass: &[u8]) -> Vec<u8> {
        use crate::vault::{TEST_KDF, seal};
        seal(pass, lines.as_bytes(), TEST_KDF, [3; 16], [4; 12]).unwrap()
    }

    fn user_vault_lines(uid: u32) -> String {
        format!(
            "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}\nkey proto=mesh_id role=client dom={DOM} !priv={} cert={}\n",
            authority_pub_hex(),
            hex(&CLIENT_SEED),
            cert_hex_flags(CLIENT_SEED, 9, uid, CertFlags::NODE | CertFlags::USER)
        )
    }

    /// The machine's keys without the user's: the server identity and peers.
    fn machine_keys(ctx: &mut Ctx) {
        add_mesh_keys(ctx);
        ctx.ctl(&format!("delkey proto=mesh_id role=client dom={DOM}"));
    }

    fn unlock(ctx: &mut Ctx, line: &str) -> Result<(), String> {
        ctx.with(|c| ctl_write(c, line, false))
    }

    #[test]
    fn a_vault_unlocks_into_factotum_and_its_key_logs_in() {
        use crate::wire::AuthInfo;
        let mut ctx = Ctx::new();
        machine_keys(&mut ctx);
        ctx.env.files.insert("/usr/alice/lib/mesh.vault".into(), vault_bytes(&user_vault_lines(1001), b"pw"));
        let before = ctx.ring.len();
        let err = unlock(&mut ctx, "unlock vault=/usr/alice/lib/mesh.vault !passphrase=nope").unwrap_err();
        assert!(err.contains("wrong passphrase"), "{err}");
        assert_eq!(ctx.ring.len(), before, "a wrong passphrase loads nothing");

        unlock(&mut ctx, "unlock vault=/usr/alice/lib/mesh.vault !passphrase=pw").unwrap();
        let mut fss = FsState::new("glenda".to_string());
        let mut out = [0u8; 8192];
        let n = crate::rpc::read_key_list(&ctx.ring, "glenda", false, &mut fss, &mut out);
        let listed = String::from_utf8_lossy(&out[..n]);
        assert!(listed.contains("proto=mesh_id role=client") && listed.contains("!priv?"), "{listed}");
        assert!(!listed.contains(&hex(&CLIENT_SEED)), "the unlocked seed is never echoed");

        ctx.ctl(&format!("key proto=mesh_users dom={DOM} path=/n/dom/users"));
        publish_users(&mut ctx, USERS, 1);
        let (mut server, _) = login(&mut ctx, &server_start(" need=user")).expect("login");
        let raw = ctx.rpc(&mut server, b"authinfo");
        let (ai, _) = AuthInfo::decode(strip(&raw, b"ok ")).unwrap();
        assert_eq!(ai.cuid, b"alice");
    }

    #[test]
    fn a_tampered_or_foreign_vault_is_refused() {
        let mut ctx = Ctx::new();
        machine_keys(&mut ctx);
        let before = ctx.ring.len();
        let mut tampered = vault_bytes(&user_vault_lines(1001), b"pw");
        let last = tampered.len() - 40;
        tampered[last] ^= 1;
        ctx.env.files.insert("/v/tampered".into(), tampered);
        assert!(unlock(&mut ctx, "unlock vault=/v/tampered !passphrase=pw").unwrap_err().contains("altered"));

        // A !priv the cert does not bind, an uncertified key, a non-mesh key
        // and a cert from another authority are all refused before loading.
        let wrong_priv = user_vault_lines(1001).replace(&hex(&CLIENT_SEED), &hex(&[0x77; 32]));
        let certless = format!("key proto=mesh_id role=client dom={DOM} !priv={}\n", hex(&CLIENT_SEED));
        let pass = "key proto=pass user=alice !password=x\n".to_string();
        let foreign = user_vault_lines(1001).replace(&authority_pub_hex(), &hex(&DalekEd25519.pubkey_from_seed(&[0x99; 32])));
        for (name, lines, want) in [
            ("wrong", wrong_priv, "does not bind"),
            ("certless", certless, "CA-certified"),
            ("pass", pass, "only mesh keys"),
            ("foreign", foreign, "cert refused"),
        ] {
            ctx.env.files.insert(format!("/v/{name}"), vault_bytes(&lines, b"pw"));
            let err = unlock(&mut ctx, &format!("unlock vault=/v/{name} !passphrase=pw")).unwrap_err();
            assert!(err.contains(want), "{name}: {err}");
            assert_eq!(ctx.ring.len(), before, "{name}: nothing loads");
        }
        assert!(unlock(&mut ctx, "unlock vault=/v/none !passphrase=pw").is_err());
        assert!(unlock(&mut ctx, "unlock vault=/v/wrong").unwrap_err().contains("no !passphrase"));
    }

    #[test]
    fn the_passphrase_prompt_unlocks_through_a_fake_console() {
        use crate::getkey::{tests::FakeCons, unlock_prompt};
        let mut ctx = Ctx::new();
        machine_keys(&mut ctx);
        ctx.env.files.insert("/v/alice".into(), vault_bytes(&user_vault_lines(1001), b"s3cret"));
        let mut cons = FakeCons::new(b"guess\ns3cret\n");
        unlock_prompt(&mut cons, "/v/alice", |pass| {
            ctx.with(|c| crate::vault::unlock(c, "/v/alice", pass, None)).map(|_| ())
        })
        .unwrap();
        assert!(cons.out.contains("passphrase for /v/alice: <rawon>"), "{}", cons.out);
        assert!(!cons.out.contains("s3cret") && !cons.out.contains("guess"), "never echoed");
        assert!(cons.out.contains("wrong passphrase"), "{}", cons.out);
        assert!(ctx.ring.keys().iter().any(|k| k.attr.find_val("role") == Some("client")));
    }


    #[test]
    fn ctl_key_grammar_pins_canonical_mesh_lines_and_refuses_design_aliases() {
        let mut ctx = Ctx::new();
        // The canonical lines factotum accepts today.
        for line in [
            format!(
                "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
                authority_pub_hex()
            ),
            format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&PSK)),
            format!(
                "key proto=mesh_peer dom={DOM} node={} rs={} !psk={}",
                node_hex(SERVER_SEED),
                hex(&X25519.pubkey_from_secret(&SERVER_SEED)),
                hex(&PSK)
            ),
            format!(
                "key proto=mesh_id dom={DOM} role=client !priv={} !sign={}",
                hex(&CLIENT_SEED),
                hex(&[0x51u8; 32])
            ),
            format!("key proto=mesh_crl dom={DOM} serials=9 floor=0"),
            // The operator sub-ca line of the nvram vault: mesh_ca takes a
            // private attribute and keeps it masked.
            format!("key proto=mesh_ca dom={DOM} kid=2 !signpriv={}", hex(&[0x52u8; 32])),
        ] {
            ctx.with(|c| ctl_write(c, &line, false))
                .unwrap_or_else(|e| panic!("canonical line refused: {line}: {e}"));
        }
        // The design's proto=noise_ik and proto=beacon_sig key lines are not
        // a factotum grammar: noise_ik is an RPC start and takes keys through
        // mesh_id/mesh_peer; beacon_sig is mesh_beacon_sign, whose seed is the
        // mesh_id key's !sign.
        let err = ctx
            .with(|c| {
                ctl_write(
                    c,
                    &format!(
                        "key proto=noise_ik dom={DOM} !priv={} !psk={} cert=00",
                        hex(&[0x11u8; 32]),
                        hex(&PSK)
                    ),
                    false,
                )
            })
            .unwrap_err();
        assert!(err.contains("doesn't take keys") || err.contains("unknown proto"), "{err}");
        let err = ctx
            .with(|c| {
                ctl_write(
                    c,
                    &format!("key proto=beacon_sig dom={DOM} !signpriv={}", hex(&[0x11u8; 32])),
                    false,
                )
            })
            .unwrap_err();
        assert!(err.contains("unknown proto beacon_sig"), "{err}");
        // Mesh keys keep the private attribute masked in the ctl listing.
        let mut fss = FsState::new("glenda".to_string());
        let mut out = [0u8; 8192];
        let n = ctx.with(|c| read_key_list(c.ring, c.owner, false, &mut fss, &mut out));
        let listing = String::from_utf8_lossy(&out[..n]).into_owned();
        assert!(listing.contains("!signpriv?"), "{listing}");
        assert!(!listing.contains(&hex(&[0x52u8; 32])), "private value never listed");
    }

    mod chain;
}
