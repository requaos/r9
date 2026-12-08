//! Pure core of r9's Rust `factotum` (Phase 6, plan 06-01, `USER-05`).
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
pub mod des;
pub mod env;
pub mod fs;
pub mod keyring;
pub mod ndb;
pub mod proto;
pub mod rpc;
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
                    let mut ctx = CoreCtx {
                        ring: &mut ring,
                        owner: &owner,
                        askforkeys,
                        sflag,
                        debug: &mut debug,
                        seqnum: &mut seqnum,
                        log: &mut log,
                        last_err: &mut last_err,
                        env: &mut env,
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
                    let mut ctx = CoreCtx {
                        ring: &mut ring,
                        owner: &owner,
                        askforkeys,
                        sflag,
                        debug: &mut debug,
                        seqnum: &mut seqnum,
                        log: &mut log,
                        last_err: &mut last_err,
                        env: &mut env,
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
                        let mut ctx = CoreCtx {
                            ring: &mut ring,
                            owner: &owner,
                            askforkeys,
                            sflag,
                            debug: &mut debug,
                            seqnum: &mut seqnum,
                            log: &mut log,
                            last_err: &mut last_err,
                            env: &mut env,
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
                                        let mut ctx = CoreCtx {
                                            ring: &mut ring,
                                            owner: &owner,
                                            askforkeys,
                                            sflag,
                                            debug: &mut debug,
                                            seqnum: &mut seqnum,
                                            log: &mut log,
                                            last_err: &mut last_err,
                                            env: &mut env,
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
                        let n = read_proto_list(&mut fss, &mut buf);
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
