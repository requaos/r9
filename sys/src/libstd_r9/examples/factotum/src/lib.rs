//! Pure core of r9's Rust `factotum` (Phase 6, plan 06-01, `USER-05`).
//!
//! Ordinary portable `std` with no `unsafe` (`#![forbid(unsafe_code)]`) and
//! no external crates.io dependencies — only the sibling userland crates
//! `r9-9p` and `r9-cmdlib`.  All cryptography, wire formats, protocol state
//! machines, and 9P file handlers live here and are tested directly on the
//! host (`cargo xtask test-user`) and pinned against Harvey's C sources as
//! compiled.

#![forbid(unsafe_code)]

pub mod cap;
pub mod des;
pub mod ndb;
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
}
