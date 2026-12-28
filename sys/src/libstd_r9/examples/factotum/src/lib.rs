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
mod beacon_tests {
    use std::collections::HashMap;

    use crypto::beacon::{
        BEACON_MAGIC, BEACON_MAX_FRAME_LEN, BEACON_MAX_SET_LEN, BEACON_MAX_TBS_LEN,
        BEACON_MIN_FRAME_LEN, BEACON_SIGN_LABEL, DEFAULT_HOP_LIMIT, MeshBeacon,
    };
    use crypto::identity::{
        AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
        IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid,
    };
    use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
    use crypto::mac::node_id_from_pubkey;
    use ds::idset64::IdSet64;

    use crate::attr::{AttrKind, AttrList};
    use crate::env::Env;
    use crate::keyring::KeyRing;
    use crate::proto::ProtoKind;
    use crate::rpc::{
        CoreCtx, FsState, LogBuf, ctl_write, read_key_list, rpc_read, rpc_write,
    };
    use crate::wire::{TICKETLEN, TICKREQLEN};

    const DOM: &str = "example.dom";
    const NOW: u64 = 1_800_000_000;
    const CA_SEED: [u8; 32] = [0x11; 32];
    const ISSUER: [u8; 16] = [0x44; 16];
    const SUB_SEED: [u8; 32] = [0x55; 32];
    const SUB_ISSUER: [u8; 16] = [0x66; 16];
    const SERIAL: u64 = (1u64 << 32) + 42;

    struct MeshEnv {
        rng: u32,
        files: HashMap<String, Vec<u8>>,
        mtime: u64,
    }

    impl Env for MeshEnv {
        fn fill_random(&mut self, dst: &mut [u8]) {
            for b in dst {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 17;
                self.rng ^= self.rng << 5;
                *b = self.rng as u8;
            }
        }
        fn register_caphash(&mut self, _hash: &[u8; 20]) -> bool {
            false
        }
        fn get_as_tickets(
            &mut self,
            _d: &str,
            _t: &[u8; TICKREQLEN],
        ) -> Result<[u8; 2 * TICKETLEN], String> {
            Err("no auth server".into())
        }
        fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.files.get(path).cloned().ok_or_else(|| format!("{path}: not found"))
        }
        fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
            self.files.insert(path.to_string(), data.to_vec());
            Ok(())
        }
        fn now_unix(&self) -> u64 {
            NOW
        }
        fn file_mtime(&mut self, path: &str) -> Option<u64> {
            self.files.contains_key(path).then_some(self.mtime)
        }
    }

    struct Core {
        ring: KeyRing,
        env: MeshEnv,
        debug: bool,
        seq: u32,
        log: LogBuf,
        err: String,
        vault: Option<crate::vault::VaultSession>,
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn set(ids: &[u64]) -> IdSet64 {
        IdSet64::from_sorted_unique(ids).unwrap()
    }

    fn padded(text: &str) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[..text.len()].copy_from_slice(text.as_bytes());
        out
    }

    fn pin_with(seed: &[u8; 32]) -> RootPin {
        RootPin {
            domain: Domain::from_name(DOM),
            key: AuthorityKey {
                issuer_id: IssuerId::new(ISSUER).unwrap(),
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
            },
        }
    }

    fn pin() -> RootPin {
        pin_with(&CA_SEED)
    }

    fn sign_crl(
        fields: CrlFields,
        root: &RootPin,
        seed: &[u8; 32],
        issuers: &[(IssuerId, &[u64])],
        uids: &[u64],
    ) -> Vec<u8> {
        let sets: Vec<(IssuerId, IdSet64)> = issuers
            .iter()
            .filter(|(_, serials)| !serials.is_empty())
            .map(|(id, serials)| (*id, set(serials)))
            .collect();
        let mut sets = sets;
        sets.sort_by_key(|(id, _)| *id);
        let refs: Vec<(IssuerId, &IdSet64)> = sets.iter().map(|(id, s)| (*id, s)).collect();
        fields.sign(root, &set(uids), &refs, seed).unwrap()
    }

    fn good_crl() -> Vec<u8> {
        sign_crl(CrlFields { seq: 10, min_valid_epoch: 1, current_epoch: 5 }, &pin(), &CA_SEED, &[], &[])
    }

    impl Core {
        fn new(crl: Vec<u8>, mtime: u64) -> Self {
            let mut files = HashMap::new();
            files.insert(format!("/n/dom/{DOM}/revoked.roar"), crl);
            let mut core = Self {
                ring: KeyRing::new(),
                env: MeshEnv { rng: 0x2468_ace1, files, mtime },
                debug: false,
                seq: 0,
                log: LogBuf::new(),
                err: String::new(),
                vault: None,
            };
            core.ctl(&format!(
                "key proto=mesh_ca dom={DOM} issuer={} kid=1 epoch=1 pub={}",
                hex(&ISSUER),
                hex(&DalekEd25519.pubkey_from_seed(&CA_SEED))
            ))
            .expect("mesh_ca");
            core.ctl(&format!(
                "key proto=mesh_crl dom={DOM} path=/n/dom/{DOM}/revoked.roar"
            ))
            .expect("mesh_crl");
            core
        }

        fn good() -> Self {
            Self::new(good_crl(), NOW - 60)
        }

        fn ctx(&mut self) -> CoreCtx<'_, MeshEnv> {
            CoreCtx {
                ring: &mut self.ring,
                owner: "glenda",
                askforkeys: false,
                sflag: false,
                legacy: false,
                debug: &mut self.debug,
                seqnum: &mut self.seq,
                log: &mut self.log,
                last_err: &mut self.err,
                env: &mut self.env,
                vault: &mut self.vault,
            }
        }

        fn ctl(&mut self, line: &str) -> Result<(), String> {
            ctl_write(&mut self.ctx(), line, false)
        }

        fn listing(&self) -> String {
            let mut fss = FsState::new("glenda".into());
            let mut out = vec![0u8; 262_144];
            let n = read_key_list(&self.ring, "glenda", false, &mut fss, &mut out);
            String::from_utf8_lossy(&out[..n]).into_owned()
        }

        fn rpc(&mut self, fss: &mut FsState, line: &[u8]) -> Vec<u8> {
            rpc_write(fss, line).expect("rpc write fits");
            let mut out = [0u8; 4096];
            let n = rpc_read(fss, &mut self.ctx(), &mut out).expect("rpc read fits");
            out[..n].to_vec()
        }

        fn pending_field(&self, prefix: &str) -> [u8; 32] {
            let line = self.listing();
            let field = line
                .lines()
                .filter(|l| l.contains("role=enroll"))
                .flat_map(str::split_whitespace)
                .find_map(|w| w.strip_prefix(prefix))
                .expect("pending field listed");
            hex32(field).expect("32 hex bytes")
        }

        fn pending_pub(&self) -> [u8; 32] {
            self.pending_field("pub=")
        }

        fn pending_sign(&self) -> [u8; 32] {
            self.pending_field("sign=")
        }
    }

    fn hex32(text: &str) -> Option<[u8; 32]> {
        let bytes = crate::proto::noise_ik::unhex(text)?;
        (bytes.len() == 32).then(|| bytes.try_into().ok()).flatten()
    }

    struct Peer {
        sign_seed: [u8; 32],
        sign_pub: [u8; 32],
        node_id: [u8; 16],
        leaf_ref: CertificateRef,
        parent_ref: Option<CertificateRef>,
        cred: Vec<u8>,
    }

    fn direct_peer(
        serial: u64,
        subject: Subject,
        x_seed: [u8; 32],
        sign_seed: [u8; 32],
        groups: &[u64],
        valid_from: u16,
        expires: u16,
    ) -> Peer {
        let public = X25519.pubkey_from_secret(&x_seed);
        let sign_pub = DalekEd25519.pubkey_from_seed(&sign_seed);
        let leaf_ref = CertificateRef {
            domain: Domain::from_name(DOM),
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            serial: Serial::new(serial).unwrap(),
        };
        let fields = CertificateFields {
            reference: leaf_ref,
            issuer_kid: KeyId::new(1).unwrap(),
            valid_from,
            expires,
            static_x25519_pub: public,
            beacon_signing_pub: sign_pub,
            subject,
        };
        let leaf = BundledCertificate::sign(fields, &set(groups), &CA_SEED).unwrap();
        let cred = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
        Peer {
            sign_seed,
            sign_pub,
            node_id: node_id_from_pubkey(&public),
            leaf_ref,
            parent_ref: None,
            cred,
        }
    }

    fn delegated_peer(
        serial: u64,
        subject: Subject,
        x_seed: [u8; 32],
        sign_seed: [u8; 32],
        groups: &[u64],
    ) -> Peer {
        let public = X25519.pubkey_from_secret(&x_seed);
        let sign_pub = DalekEd25519.pubkey_from_seed(&sign_seed);
        let parent_key = AuthorityKey {
            issuer_id: IssuerId::new(SUB_ISSUER).unwrap(),
            kid: KeyId::new(7).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SUB_SEED),
        };
        let parent_ref = CertificateRef {
            domain: Domain::from_name(DOM),
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            serial: Serial::new(502).unwrap(),
        };
        let parent_fields = CertificateFields {
            reference: parent_ref,
            issuer_kid: KeyId::new(1).unwrap(),
            valid_from: 1,
            expires: 100,
            static_x25519_pub: X25519.pubkey_from_secret(&[0x56; 32]),
            beacon_signing_pub: [0; 32],
            subject: Subject::Authority(parent_key),
        };
        let parent = BundledCertificate::sign(parent_fields, &set(groups), &CA_SEED).unwrap();
        let leaf_ref = CertificateRef {
            domain: Domain::from_name(DOM),
            issuer_id: IssuerId::new(SUB_ISSUER).unwrap(),
            serial: Serial::new(serial).unwrap(),
        };
        let leaf_fields = CertificateFields {
            reference: leaf_ref,
            issuer_kid: KeyId::new(7).unwrap(),
            valid_from: 1,
            expires: 100,
            static_x25519_pub: public,
            beacon_signing_pub: sign_pub,
            subject,
        };
        let leaf = BundledCertificate::sign(leaf_fields, &set(groups), &SUB_SEED).unwrap();
        let cred = ParsedCredential::new(leaf, Some(parent)).unwrap().to_bytes().unwrap();
        Peer {
            sign_seed,
            sign_pub,
            node_id: node_id_from_pubkey(&public),
            leaf_ref,
            parent_ref: Some(parent_ref),
            cred,
        }
    }

    impl Peer {
        fn beacon_with(&self, req_groups: IdSet64) -> MeshBeacon {
            MeshBeacon {
                magic: BEACON_MAGIC,
                epoch: 3,
                nonce: 7,
                node_id: self.node_id,
                domain_hash: Domain::from_name(DOM).0,
                res_class: padded("gpu"),
                res_instance: padded("compute"),
                issuer_id: *self.leaf_ref.issuer_id.as_bytes(),
                serial: self.leaf_ref.serial.get(),
                hop_limit: DEFAULT_HOP_LIMIT,
                addr_family: 6,
                port: 564,
                net_addr: [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
                frame_bytes: 0,
                reserved: [0; 6],
                req_groups,
                signature: [0; 64],
            }
        }

        fn signed(&self, req_groups: IdSet64) -> (MeshBeacon, Vec<u8>) {
            let mut beacon = self.beacon_with(req_groups);
            beacon.sign(&self.sign_seed).unwrap();
            let wire = beacon.encode_wire().unwrap();
            (beacon, wire)
        }
    }

    fn store_peer_full(core: &mut Core, peer: &Peer, node: &str) {
        core.ctl(&format!(
            "key proto=mesh_peer dom={node} node={} issuer={} serial={} cred={}",
            hex(&peer.node_id),
            peer.leaf_ref.issuer_id,
            peer.leaf_ref.serial,
            hex(&peer.cred),
        ))
        .expect("mesh_peer credential");
    }

    fn store_peer_digest(core: &mut Core, peer: &Peer, node: &str) -> String {
        let digest = hex(&crypto::mac::blake3_hash(&peer.cred));
        let path = format!("/store/{digest}");
        core.env.files.insert(path.clone(), peer.cred.clone());
        core.ctl(&format!(
            "key proto=mesh_peer dom={node} node={} issuer={} serial={} cred={digest} path={path}",
            hex(&peer.node_id),
            peer.leaf_ref.issuer_id,
            peer.leaf_ref.serial,
        ))
        .expect("mesh_peer digest credential");
        path
    }

    fn verify_reply(core: &mut Core, frame: &[u8]) -> String {
        let mut fss = FsState::new("glenda".into());
        let start = format!("start proto=mesh_beacon_verify dom={DOM}");
        assert_eq!(core.rpc(&mut fss, start.as_bytes()), b"ok");
        let mut write = b"write ".to_vec();
        write.extend_from_slice(frame);
        assert_eq!(core.rpc(&mut fss, &write), b"ok");
        String::from_utf8(core.rpc(&mut fss, b"read")).unwrap()
    }

    fn sign_reply(core: &mut Core, tbs: &[u8]) -> Vec<u8> {
        let mut fss = FsState::new("glenda".into());
        let start = format!("start proto=mesh_beacon_sign dom={DOM}");
        assert_eq!(core.rpc(&mut fss, start.as_bytes()), b"ok");
        let mut write = b"write ".to_vec();
        write.extend_from_slice(tbs);
        core.rpc(&mut fss, &write)
    }

    fn install_local(core: &mut Core, serial: u64, subject: Subject) -> ([u8; 32], [u8; 32], Vec<u8>) {
        core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
        let public = core.pending_pub();
        let sign_pub = core.pending_sign();
        let leaf_ref = CertificateRef {
            domain: Domain::from_name(DOM),
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            serial: Serial::new(serial).unwrap(),
        };
        let fields = CertificateFields {
            reference: leaf_ref,
            issuer_kid: KeyId::new(1).unwrap(),
            valid_from: 1,
            expires: 100,
            static_x25519_pub: public,
            beacon_signing_pub: sign_pub,
            subject,
        };
        let leaf = BundledCertificate::sign(fields, &set(&[0, 64]), &CA_SEED).unwrap();
        let cred = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
        core.ctl(&format!("key proto=mesh_id dom={DOM} cred={} role=server", hex(&cred)))
            .expect("install");
        (public, sign_pub, cred)
    }

    fn local_beacon(public: [u8; 32], sign_pub: [u8; 32], serial: u64, req: IdSet64) -> (MeshBeacon, Vec<u8>) {
        let mut beacon = MeshBeacon {
            magic: BEACON_MAGIC,
            epoch: 3,
            nonce: 9,
            node_id: node_id_from_pubkey(&public),
            domain_hash: Domain::from_name(DOM).0,
            res_class: padded("gpu"),
            res_instance: padded("compute"),
            issuer_id: ISSUER,
            serial,
            hop_limit: DEFAULT_HOP_LIMIT,
            addr_family: 6,
            port: 564,
            net_addr: [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            frame_bytes: 0,
            reserved: [0; 6],
            req_groups: req,
            signature: [0; 64],
        };
        let _ = sign_pub;
        beacon.signature = [0; 64];
        (beacon, Vec::new())
    }

    fn max_set_984() -> IdSet64 {
        let mut ids = Vec::new();
        for high in 1..=52u64 {
            let base = high << 32;
            if high <= 8 {
                ids.extend([base | 7, base | 8, base | 9]);
            } else {
                ids.push(base);
            }
        }
        let set = IdSet64::from_sorted_unique(&ids).unwrap();
        assert_eq!(set.encoded_len().unwrap(), BEACON_MAX_SET_LEN);
        set
    }

    fn ordinary_set() -> IdSet64 {
        set(&[0, 63, 64, 8192, (1u64 << 32) + 1, (1u64 << 53) + 1, u64::MAX])
    }

    #[test]
    fn sign_succeeds_across_bounds_and_rejects_old_or_mismatched_tbs() {
        let mut core = Core::good();
        let serial = SERIAL;
        let (public, sign_pub, _cred) =
            install_local(&mut core, serial, Subject::User(Uid::new(1001).unwrap()));
        let listing = core.listing();
        assert!(listing.contains("!priv?") && listing.contains("!sign?"));
        assert!(!listing.contains(&hex(&[0x24, 0x68, 0xac])));

        for req in [IdSet64::new(), ordinary_set(), max_set_984()] {
            let (beacon, _) = local_beacon(public, sign_pub, serial, req.clone());
            assert!(beacon.signature == [0; 64]);
            let tbs = beacon.encode_tbs().unwrap();
            assert!((168..=BEACON_MAX_TBS_LEN).contains(&tbs.len()));
            let mut fss = FsState::new("glenda".into());
            let start = format!("start proto=mesh_beacon_sign dom={DOM}");
            assert_eq!(core.rpc(&mut fss, start.as_bytes()), b"ok");
            let mut write = b"write ".to_vec();
            write.extend_from_slice(&tbs);
            assert_eq!(core.rpc(&mut fss, &write), b"ok");
            let reply = core.rpc(&mut fss, b"read");
            let sig = reply.strip_prefix(b"ok done ").expect("ok done sig");
            assert_eq!(sig.len(), 64);
            let sig: [u8; 64] = sig.try_into().unwrap();
            assert!(DalekEd25519.verify_strict_checked(
                &sign_pub,
                BEACON_SIGN_LABEL,
                &tbs,
                &sig
            ));
            // Old label signature must not verify.
            assert!(!DalekEd25519.verify_strict_checked(
                &sign_pub,
                b"r9 mesh beacon sig",
                &tbs,
                &sig
            ));
        }

        let (max_beacon, _) = local_beacon(public, sign_pub, serial, max_set_984());
        let max_tbs = max_beacon.encode_tbs().unwrap();
        assert_eq!(max_tbs.len(), BEACON_MAX_TBS_LEN);
        let mut over_max_tbs = max_tbs;
        over_max_tbs.push(0);
        assert!(sign_reply(&mut core, &over_max_tbs).starts_with(b"error "));

        let (beacon, _) = local_beacon(public, sign_pub, serial, IdSet64::new());
        let tbs = beacon.encode_tbs().unwrap();
        for bad in [
            vec![0u8; 144],
            {
                let mut v = tbs.clone();
                v[0] ^= 1;
                v
            },
            {
                let mut v = tbs.clone();
                v[36] ^= 1;
                v
            },
            {
                let mut v = tbs.clone();
                v[20] ^= 1;
                v
            },
            {
                let mut v = tbs.clone();
                v[84] ^= 1;
                v
            },
            {
                let mut v = tbs.clone();
                v[99] ^= 1;
                v
            },
            tbs[..167].to_vec(),
            {
                let mut v = tbs.clone();
                v.extend_from_slice(&[0; 3]);
                v
            },
        ] {
            let reply = sign_reply(&mut core, &bad);
            assert!(
                reply.starts_with(b"error "),
                "bad TBS accepted: {reply:?}"
            );
        }
        let mut old_magic = vec![0u8; 208];
        old_magic[..6].copy_from_slice(b"R9MSH1");
        old_magic[6..8].copy_from_slice(&1u16.to_le_bytes());
        assert!(sign_reply(&mut core, &old_magic).starts_with(b"error "));
    }

    fn certified_key_without_sign(
        core: &mut Core,
        serial: u64,
        subject: Subject,
        private_sign: Option<[u8; 32]>,
    ) -> Vec<u8> {
        let x_seed = [0x21; 32];
        let public = X25519.pubkey_from_secret(&x_seed);
        let cert_sign_seed = [0x31; 32];
        let cert_sign_pub = DalekEd25519.pubkey_from_seed(&cert_sign_seed);
        let leaf_ref = CertificateRef {
            domain: Domain::from_name(DOM),
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            serial: Serial::new(serial).unwrap(),
        };
        let fields = CertificateFields {
            reference: leaf_ref,
            issuer_kid: KeyId::new(1).unwrap(),
            valid_from: 1,
            expires: 100,
            static_x25519_pub: public,
            beacon_signing_pub: cert_sign_pub,
            subject,
        };
        let leaf = BundledCertificate::sign(fields, &set(&[0]), &CA_SEED).unwrap();
        let cred = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
        let mut attr = AttrList::new();
        attr.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
        attr.push(AttrKind::Nameval, "role", "server");
        attr.push(AttrKind::Nameval, "dom", DOM);
        attr.push(AttrKind::Nameval, "node", hex(&node_id_from_pubkey(&public)));
        attr.push(AttrKind::Nameval, "pub", hex(&public));
        attr.push(AttrKind::Nameval, "sign", hex(&cert_sign_pub));
        attr.push(AttrKind::Nameval, "issuer", hex(&ISSUER));
        attr.push(AttrKind::Nameval, "serial", serial.to_string());
        attr.push(AttrKind::Nameval, "cred", hex(&cred));
        let mut private = AttrList::new();
        private.push(AttrKind::Nameval, "!priv", hex(&x_seed));
        if let Some(seed) = private_sign {
            private.push(AttrKind::Nameval, "!sign", hex(&seed));
        }
        core.ring.replace_key(ProtoKind::MeshId, attr, private, None, false);
        cred
    }

    #[test]
    fn sign_refuses_missing_or_mismatched_sign_and_never_falls_back_to_priv() {
        let mut core = Core::good();
        let serial = 77;
        let x_seed = [0x21; 32];
        let public = X25519.pubkey_from_secret(&x_seed);
        certified_key_without_sign(&mut core, serial, Subject::Node, None);
        let (beacon, _) = local_beacon(public, [0; 32], serial, IdSet64::new());
        let tbs = beacon.encode_tbs().unwrap();
        assert!(sign_reply(&mut core, &tbs).starts_with(b"error "));

        let mut wrong = Core::good();
        certified_key_without_sign(
            &mut wrong,
            serial,
            Subject::Node,
            Some([0x99; 32]),
        );
        assert!(sign_reply(&mut wrong, &tbs).starts_with(b"error "));

        // Revoked and stale trust refuse signing.
        let mut revoked = Core::good();
        revoked.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
        let revoke_pub = revoked.pending_pub();
        let sign_pub = revoked.pending_sign();
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: Domain::from_name(DOM),
                issuer_id: IssuerId::new(ISSUER).unwrap(),
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: KeyId::new(1).unwrap(),
            valid_from: 1,
            expires: 100,
            static_x25519_pub: revoke_pub,
            beacon_signing_pub: sign_pub,
            subject: Subject::Node,
        };
        let leaf = BundledCertificate::sign(fields, &set(&[]), &CA_SEED).unwrap();
        let cred = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
        revoked
            .ctl(&format!("key proto=mesh_id dom={DOM} cred={} role=server", hex(&cred)))
            .unwrap();
        revoked.env.files.insert(
            format!("/n/dom/{DOM}/revoked.roar"),
            sign_crl(
                CrlFields { seq: 11, min_valid_epoch: 1, current_epoch: 5 },
                &pin(),
                &CA_SEED,
                &[(pin().key.issuer_id, &[serial])],
                &[],
            ),
        );
        let (rb, _) = local_beacon(revoke_pub, sign_pub, serial, IdSet64::new());
        let rtbs = rb.encode_tbs().unwrap();
        assert!(sign_reply(&mut revoked, &rtbs).starts_with(b"error "));

        let mut stale = Core::new(good_crl(), NOW - 60);
        stale.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
        let stale_pub = stale.pending_pub();
        let stale_sign = stale.pending_sign();
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: Domain::from_name(DOM),
                issuer_id: IssuerId::new(ISSUER).unwrap(),
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: KeyId::new(1).unwrap(),
            valid_from: 1,
            expires: 100,
            static_x25519_pub: stale_pub,
            beacon_signing_pub: stale_sign,
            subject: Subject::Node,
        };
        let leaf = BundledCertificate::sign(fields, &set(&[]), &CA_SEED).unwrap();
        let cred = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
        stale
            .ctl(&format!("key proto=mesh_id dom={DOM} cred={} role=server", hex(&cred)))
            .unwrap();
        stale.env.mtime = NOW - 3 * 86_400;
        let (sb, _) = local_beacon(stale_pub, stale_sign, serial, IdSet64::new());
        let stbs = sb.encode_tbs().unwrap();
        assert!(sign_reply(&mut stale, &stbs).starts_with(b"error "));
    }

    #[test]
    fn sign_refuses_ambiguous_matching_mesh_ids() {
        let mut core = Core::good();
        let serial = 88;
        let x_seed = [0x22; 32];
        let public = X25519.pubkey_from_secret(&x_seed);
        let sign_pub = DalekEd25519.pubkey_from_seed(&[0x32; 32]);
        for tag in ["1", "2"] {
            let fields = CertificateFields {
                reference: CertificateRef {
                    domain: Domain::from_name(DOM),
                    issuer_id: IssuerId::new(ISSUER).unwrap(),
                    serial: Serial::new(serial).unwrap(),
                },
                issuer_kid: KeyId::new(1).unwrap(),
                valid_from: 1,
                expires: 100,
                static_x25519_pub: public,
                beacon_signing_pub: sign_pub,
                subject: Subject::Node,
            };
            let leaf = BundledCertificate::sign(fields, &set(&[]), &CA_SEED).unwrap();
            let cred = ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap();
            let mut attr = AttrList::new();
            attr.push(AttrKind::Nameval, "proto", ProtoKind::MeshId.name());
            attr.push(AttrKind::Nameval, "role", "server");
            attr.push(AttrKind::Nameval, "dom", DOM);
            attr.push(AttrKind::Nameval, "issuer", hex(&ISSUER));
            attr.push(AttrKind::Nameval, "serial", serial.to_string());
            attr.push(AttrKind::Nameval, "tag", tag);
            attr.push(AttrKind::Nameval, "cred", hex(&cred));
            let mut private = AttrList::new();
            private.push(AttrKind::Nameval, "!priv", hex(&x_seed));
            private.push(AttrKind::Nameval, "!sign", hex(&[0x32; 32]));
            core.ring.replace_key(ProtoKind::MeshId, attr, private, None, false);
        }
        let (beacon, _) = local_beacon(public, sign_pub, serial, IdSet64::new());
        let tbs = beacon.encode_tbs().unwrap();
        assert!(sign_reply(&mut core, &tbs).starts_with(b"error "));
    }

    #[test]
    fn verify_accepts_min_max_full_width_and_digest_store() {
        let mut core = Core::good();
        let peer = direct_peer(
            u64::MAX,
            Subject::User(Uid::new((1u64 << 53) + 1).unwrap()),
            [0x41; 32],
            [0x42; 32],
            &[0, 64, u64::MAX],
            1,
            100,
        );
        store_peer_full(&mut core, &peer, DOM);
        for req in [IdSet64::new(), ordinary_set(), max_set_984()] {
            let (beacon, wire) = peer.signed(req);
            assert!((BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&wire.len()));
            assert_eq!(verify_reply(&mut core, &wire), "ok done ok");
            assert!(beacon.verify(&peer.sign_pub));
        }

        let mut digest_core = Core::good();
        store_peer_digest(&mut digest_core, &peer, DOM);
        let (_, wire) = peer.signed(ordinary_set());
        assert_eq!(verify_reply(&mut digest_core, &wire), "ok done ok");

        let mut file_core = Core::good();
        let path = format!("/n/dom/{DOM}/peers/{}.cred", hex(&peer.node_id));
        file_core.env.files.insert(path, peer.cred.clone());
        assert_eq!(verify_reply(&mut file_core, &wire), "ok done ok");
    }

    #[test]
    fn verify_rejects_revoked_leaf_parent_uid_and_keeps_equal_serials_independent() {
        let serial = SERIAL;
        let peer = direct_peer(
            serial,
            Subject::User(Uid::new(1001).unwrap()),
            [0x41; 32],
            [0x42; 32],
            &[0],
            1,
            100,
        );
        let mut leaf_revoked = Core::new(
            sign_crl(
                CrlFields { seq: 11, min_valid_epoch: 1, current_epoch: 5 },
                &pin(),
                &CA_SEED,
                &[(pin().key.issuer_id, &[serial])],
                &[],
            ),
            NOW - 60,
        );
        store_peer_full(&mut leaf_revoked, &peer, DOM);
        let (_, wire) = peer.signed(IdSet64::new());
        assert_eq!(verify_reply(&mut leaf_revoked, &wire), "ok done revoked");

        let other_issuer = IssuerId::new([0x99; 16]).unwrap();
        let mut independent = Core::new(
            sign_crl(
                CrlFields { seq: 11, min_valid_epoch: 1, current_epoch: 5 },
                &pin(),
                &CA_SEED,
                &[(other_issuer, &[serial])],
                &[],
            ),
            NOW - 60,
        );
        store_peer_full(&mut independent, &peer, DOM);
        assert_eq!(verify_reply(&mut independent, &wire), "ok done ok");

        let mut uid_revoked = Core::new(
            sign_crl(
                CrlFields { seq: 11, min_valid_epoch: 1, current_epoch: 5 },
                &pin(),
                &CA_SEED,
                &[],
                &[1001],
            ),
            NOW - 60,
        );
        store_peer_full(&mut uid_revoked, &peer, DOM);
        assert_eq!(verify_reply(&mut uid_revoked, &wire), "ok done revoked");

        let delegated = delegated_peer(
            777,
            Subject::User(Uid::new(1002).unwrap()),
            [0x43; 32],
            [0x44; 32],
            &[0],
        );
        let parent_ref = delegated.parent_ref.unwrap();
        let mut parent_revoked = Core::new(
            sign_crl(
                CrlFields { seq: 11, min_valid_epoch: 1, current_epoch: 5 },
                &pin(),
                &CA_SEED,
                &[(parent_ref.issuer_id, &[parent_ref.serial.get()])],
                &[],
            ),
            NOW - 60,
        );
        store_peer_full(&mut parent_revoked, &delegated, DOM);
        let (_, dwire) = delegated.signed(IdSet64::new());
        assert_eq!(verify_reply(&mut parent_revoked, &dwire), "ok done revoked");

        let mut delegated_ok = Core::good();
        store_peer_full(&mut delegated_ok, &delegated, DOM);
        assert_eq!(verify_reply(&mut delegated_ok, &dwire), "ok done ok");

        let mut leaf_delegated_revoked = Core::new(
            sign_crl(
                CrlFields { seq: 11, min_valid_epoch: 1, current_epoch: 5 },
                &pin(),
                &CA_SEED,
                &[(delegated.leaf_ref.issuer_id, &[delegated.leaf_ref.serial.get()])],
                &[],
            ),
            NOW - 60,
        );
        store_peer_full(&mut leaf_delegated_revoked, &delegated, DOM);
        assert_eq!(verify_reply(&mut leaf_delegated_revoked, &dwire), "ok done revoked");
    }

    #[test]
    fn verify_fails_closed_on_trust_credential_and_frame_faults() {
        let peer = direct_peer(
            SERIAL,
            Subject::Node,
            [0x41; 32],
            [0x42; 32],
            &[0],
            1,
            100,
        );
        let (_, wire) = peer.signed(IdSet64::new());

        let mut missing_cred = Core::good();
        assert_eq!(verify_reply(&mut missing_cred, &wire), "ok done bad");
        missing_cred.ctl(&format!(
            "key proto=mesh_peer dom={DOM} node={} issuer={} serial={} cert=deadbeef",
            hex(&peer.node_id),
            peer.leaf_ref.issuer_id,
            peer.leaf_ref.serial,
        )).unwrap();
        assert_eq!(verify_reply(&mut missing_cred, &wire), "ok done bad");

        let mut wrong_pin = Core::new(good_crl(), NOW - 60);
        wrong_pin.ring.del_keys(&AttrList::parse(&format!("proto=mesh_ca dom={DOM}")));
        wrong_pin
            .ctl(&format!(
                "key proto=mesh_ca dom={DOM} issuer={} kid=1 epoch=1 pub={}",
                hex(&ISSUER),
                hex(&DalekEd25519.pubkey_from_seed(&[0x99; 32]))
            ))
            .unwrap();
        store_peer_full(&mut wrong_pin, &peer, DOM);
        assert_eq!(verify_reply(&mut wrong_pin, &wire), "ok done bad");

        let mut stale = Core::new(good_crl(), NOW - 3 * 86_400);
        store_peer_full(&mut stale, &peer, DOM);
        assert_eq!(verify_reply(&mut stale, &wire), "ok done bad");

        let mut old_crl_bytes = good_crl();
        old_crl_bytes[..8].copy_from_slice(b"R9CRL002");
        let mut old_crl = Core::new(old_crl_bytes, NOW - 60);
        store_peer_full(&mut old_crl, &peer, DOM);
        assert_eq!(verify_reply(&mut old_crl, &wire), "ok done bad");

        let mut old_label_crl = good_crl();
        let old_sig = DalekEd25519.try_sign(&CA_SEED, b"r9 mesh crl v2\0", &old_label_crl[..112]).unwrap();
        old_label_crl[112..176].copy_from_slice(&old_sig);
        let mut old_label_core = Core::new(old_label_crl, NOW - 60);
        store_peer_full(&mut old_label_core, &peer, DOM);
        assert_eq!(verify_reply(&mut old_label_core, &wire), "ok done bad");

        let mut missing_crl = Core::good();
        missing_crl.env.files.remove(&format!("/n/dom/{DOM}/revoked.roar"));
        store_peer_full(&mut missing_crl, &peer, DOM);
        assert_eq!(verify_reply(&mut missing_crl, &wire), "ok done bad");

        let mut missing_ca = Core::good();
        missing_ca.ring.del_keys(&AttrList::parse(&format!("proto=mesh_ca dom={DOM}")));
        store_peer_full(&mut missing_ca, &peer, DOM);
        assert_eq!(verify_reply(&mut missing_ca, &wire), "ok done bad");

        let mut expired = Core::new(
            sign_crl(CrlFields { seq: 12, min_valid_epoch: 1, current_epoch: 101 }, &pin(), &CA_SEED, &[], &[]),
            NOW - 60,
        );
        store_peer_full(&mut expired, &peer, DOM);
        assert_eq!(verify_reply(&mut expired, &wire), "ok done bad");

        let mut floor = Core::new(
            sign_crl(CrlFields { seq: 12, min_valid_epoch: 2, current_epoch: 5 }, &pin(), &CA_SEED, &[], &[]),
            NOW - 60,
        );
        store_peer_full(&mut floor, &peer, DOM);
        assert_eq!(verify_reply(&mut floor, &wire), "ok done revoked");

        let mut bad_frame = Core::good();
        store_peer_full(&mut bad_frame, &peer, DOM);
        let mut flipped = wire.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 1;
        assert_eq!(verify_reply(&mut bad_frame, &flipped), "ok done bad");
        let mut old_label_beacon = peer.beacon_with(IdSet64::new());
        let tbs = old_label_beacon.encode_tbs().unwrap();
        old_label_beacon.signature =
            DalekEd25519.try_sign(&peer.sign_seed, b"r9 mesh beacon sig", &tbs).unwrap();
        let old_label_wire = old_label_beacon.encode_wire().unwrap();
        assert_eq!(verify_reply(&mut bad_frame, &old_label_wire), "ok done bad");

        for bad in [
            vec![0u8; 231],
            vec![0u8; 232],
            vec![0u8; 208],
            vec![0u8; BEACON_MAX_FRAME_LEN + 1],
        ] {
            assert_eq!(verify_reply(&mut bad_frame, &bad), "ok done bad");
        }
        let mut old_magic = wire.clone();
        old_magic[..6].copy_from_slice(b"R9MSH1");
        old_magic[6..8].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(verify_reply(&mut bad_frame, &old_magic), "ok done bad");
        let mut legacy_crl = Core::good();
        legacy_crl
            .env
            .files
            .insert(format!("/n/dom/{DOM}/revoked.roar"), b"R9CRlegacy".to_vec());
        store_peer_full(&mut legacy_crl, &peer, DOM);
        assert_eq!(verify_reply(&mut legacy_crl, &wire), "ok done bad");
        let mut reserved = wire.clone();
        reserved[130] = 1;
        assert_eq!(verify_reply(&mut bad_frame, &reserved), "ok done bad");
        let mut wrong_domain = wire.clone();
        wrong_domain[34] ^= 1;
        assert_eq!(verify_reply(&mut bad_frame, &wrong_domain), "ok done bad");

        let mut fss = FsState::new("glenda".into());
        assert!(rpc_write(
            &mut fss,
            format!("start2 proto=mesh_beacon_verify dom={DOM}").as_bytes()
        )
        .is_err());
    }

    #[test]
    fn verify_rejects_digest_mismatch_and_legacy_cert_store() {
        let peer = direct_peer(
            SERIAL,
            Subject::Node,
            [0x41; 32],
            [0x42; 32],
            &[0],
            1,
            100,
        );
        let (_, wire) = peer.signed(IdSet64::new());
        let mut core = Core::good();
        let digest = hex(&crypto::mac::blake3_hash(&peer.cred));
        let path = format!("/store/{digest}");
        let mut altered = peer.cred.clone();
        altered[16 + 192] ^= 1;
        core.env.files.insert(path.clone(), altered);
        core.ctl(&format!(
            "key proto=mesh_peer dom={DOM} node={} issuer={} serial={} cred={digest} path={path}",
            hex(&peer.node_id),
            peer.leaf_ref.issuer_id,
            peer.leaf_ref.serial,
        ))
        .unwrap();
        assert_eq!(verify_reply(&mut core, &wire), "ok done bad");

        let mut legacy = Core::good();
        let mut legacy_cert = vec![0u8; 152];
        legacy_cert[0] = 1;
        legacy
            .ctl(&format!(
                "key proto=mesh_peer dom={DOM} node={} issuer={} serial={} cert={}",
                hex(&peer.node_id),
                peer.leaf_ref.issuer_id,
                peer.leaf_ref.serial,
                hex(&legacy_cert)
            ))
            .unwrap();
        assert_eq!(verify_reply(&mut legacy, &wire), "ok done bad");
    }

    #[test]
    fn sign_reply_verifies_as_peer_when_same_credential_is_stored() {
        let mut core = Core::good();
        let serial = SERIAL;
        let (public, sign_pub, cred) =
            install_local(&mut core, serial, Subject::Node);
        let (beacon, _) = local_beacon(public, sign_pub, serial, ordinary_set());
        let tbs = beacon.encode_tbs().unwrap();
        let mut fss = FsState::new("glenda".into());
        assert_eq!(
            core.rpc(&mut fss, format!("start proto=mesh_beacon_sign dom={DOM}").as_bytes()),
            b"ok"
        );
        let mut write = b"write ".to_vec();
        write.extend_from_slice(&tbs);
        assert_eq!(core.rpc(&mut fss, &write), b"ok");
        let reply = core.rpc(&mut fss, b"read");
        let sig: [u8; 64] = reply.strip_prefix(b"ok done ").unwrap().try_into().unwrap();
        let mut frame = tbs;
        frame.extend_from_slice(&sig);
        let parsed_peer = ParsedCredential::from_bytes(&cred).unwrap();
        let leaf = parsed_peer.leaf();
        let node = leaf.fields.node_id().0;
        core.ctl(&format!(
            "key proto=mesh_peer dom={DOM} node={} issuer={} serial={} cred={}",
            hex(&node),
            leaf.fields.reference.issuer_id,
            leaf.fields.reference.serial,
            hex(&cred),
        ))
        .unwrap();
        assert_eq!(verify_reply(&mut core, &frame), "ok done ok");
    }
}
