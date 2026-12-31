//! 9P2000 filesystem for `factotum` (`factotum/fs.c`), implementing
//! [`r9_9p::Handler`] over an injectable [`Env`].
//!
//! Tree layout:
//! ```text
//! /               (QROOT=0, DMDIR|0555)
//! `-- factotum/   (QFACTOTUM=1, DMDIR|0555)
//!     |-- confirm (QCONFIRM=5, DMEXCL|0600)
//!     |-- needkey (QNEEDKEY=8, DMEXCL|0600)
//!     |-- ctl     (QCTL=7, 0644)
//!     |-- rpc     (QRPC=2, 0666)
//!     |-- proto   (QPROTOLIST=4, 0444)
//!     `-- log     (QLOG=6, DMEXCL|0400)
//! ```

use r9_9p::{DMDIR, DMEXCL, Fid, Handler, OTRUNC, Qid, Result as P9Result, Stat, VolatilityClass};

use crate::attr::AttrList;
use crate::env::Env;
use crate::keyring::KeyRing;
use crate::rpc::{
    CoreCtx, FsState, LogBuf, SegmentNode, SegmentStart, ctl_write, read_ctl_listing,
    read_proto_list, rpc_read_with_node, rpc_write,
};

pub const QROOT: u64 = 0;
pub const QFACTOTUM: u64 = 1;
pub const QRPC: u64 = 2;
pub const QPROTOLIST: u64 = 4;
pub const QCONFIRM: u64 = 5;
pub const QLOG: u64 = 6;
pub const QCTL: u64 = 7;
pub const QNEEDKEY: u64 = 8;

struct DirEntry {
    name: &'static str,
    qid_path: u64,
    perm: u32,
}

/// Exact donor `dirtab[]` order and modes (`fs.c:260-271`).
const DIRTAB: [DirEntry; 6] = [
    DirEntry { name: "confirm", qid_path: QCONFIRM, perm: DMEXCL | 0o600 },
    DirEntry { name: "needkey", qid_path: QNEEDKEY, perm: DMEXCL | 0o600 },
    DirEntry { name: "ctl", qid_path: QCTL, perm: 0o644 },
    DirEntry { name: "rpc", qid_path: QRPC, perm: 0o666 },
    DirEntry { name: "proto", qid_path: QPROTOLIST, perm: 0o444 },
    DirEntry { name: "log", qid_path: QLOG, perm: DMEXCL | 0o400 },
];

/// Configuration flags for [`FactotumFs`].
#[derive(Clone, Debug)]
pub struct FactotumConfig {
    pub owner: String,
    pub askforkeys: bool,
    pub sflag: bool,
    pub debug: bool,
    /// `-L`: run the legacy p9sk1/p9any ticket line (off by default).
    pub legacy: bool,
}

impl FactotumConfig {
    pub fn new(owner: impl Into<String>) -> Self {
        Self { owner: owner.into(), askforkeys: true, sflag: false, debug: false, legacy: false }
    }
}

/// `factotum` 9P server (`Srv fs`, `factotum/fs.c`).
pub struct FactotumFs<E: Env> {
    ring: KeyRing,
    config: FactotumConfig,
    log: LogBuf,
    seqnum: u32,
    last_err: String,
    inuse: [bool; DIRTAB.len()],
    segment_start: Option<SegmentStart<E>>,
    segment_node: Option<SegmentNode<E>>,
    env: E,
    vault: Option<crate::vault::VaultSession>,
}

impl<E: Env> FactotumFs<E> {
    pub fn new(config: FactotumConfig, env: E) -> Self {
        Self {
            ring: KeyRing::new(),
            config,
            log: LogBuf::new(),
            seqnum: 0,
            last_err: String::new(),
            inuse: [false; DIRTAB.len()],
            segment_start: None,
            segment_node: None,
            env,
            vault: None,
        }
    }

    pub fn ring(&self) -> &KeyRing {
        &self.ring
    }

    pub fn with_segment_start(mut self, start: SegmentStart<E>) -> Self {
        self.segment_start = Some(start);
        self
    }

    pub fn with_noise(mut self) -> Self
    where
        E: crate::proto::noise_ik::Provider,
    {
        self.segment_start = Some(crate::proto::noise_ik::start);
        self.segment_node = Some(crate::proto::noise_ik::local_node);
        self
    }

    pub fn env(&self) -> &E {
        &self.env
    }

    pub fn env_mut(&mut self) -> &mut E {
        &mut self.env
    }

    pub fn config(&self) -> &FactotumConfig {
        &self.config
    }

    fn ctx(&mut self) -> CoreCtx<'_, E> {
        CoreCtx {
            ring: &mut self.ring,
            owner: &self.config.owner,
            askforkeys: self.config.askforkeys,
            sflag: self.config.sflag,
            legacy: self.config.legacy,
            debug: &mut self.config.debug,
            seqnum: &mut self.seqnum,
            log: &mut self.log,
            last_err: &mut self.last_err,
            env: &mut self.env,
            vault: &mut self.vault,
        }
    }

    /// Apply a `ctl` command directly (used at startup for `-S` NVRAM keys and
    /// in host tests).
    pub fn ctl_write(&mut self, line: &str) -> Result<(), String> {
        let mut ctx = self.ctx();
        ctl_write(&mut ctx, line, false)
    }

    /// Open a key vault and load its keys (`factotum -v`).
    pub fn unlock_vault(&mut self, path: &str, passphrase: &[u8]) -> Result<usize, String> {
        let mut ctx = self.ctx();
        crate::meshkey::unlock_profile(&mut ctx, path, passphrase, None).map(|r| r.keys)
    }

    fn fill_stat(&self, name: &str, qtype: u8, path: u64, mode: u32) -> Stat {
        let now = self.env.now_secs();
        let owner = self.config.owner.as_bytes().to_vec();
        Stat {
            r#type: 0,
            dev: 0,
            qid: Qid { r#type: qtype, vers: 0, path },
            mode,
            atime: now,
            mtime: now,
            length: 0,
            name: name.as_bytes().to_vec(),
            uid: owner.clone(),
            gid: owner,
            muid: Vec::new(),
        }
    }

    fn dir_read(&self, qpath: u64, offset: i64, fss: &mut FsState, buf: &mut [u8]) -> usize {
        if offset == 0 {
            fss.dirindex = 0;
        }
        let mut written = 0usize;
        loop {
            let stat = match qpath {
                QROOT => {
                    if fss.dirindex > 0 {
                        break;
                    }
                    self.fill_stat("factotum", Qid::QTDIR, QFACTOTUM, DMDIR | 0o555)
                }
                QFACTOTUM => {
                    let Some(entry) = DIRTAB.get(fss.dirindex) else {
                        break;
                    };
                    self.fill_stat(entry.name, Qid::QTFILE, entry.qid_path, entry.perm)
                }
                _ => break,
            };
            let Some(n) = stat.encode_into(&mut buf[written..]) else {
                break;
            };
            written += n;
            fss.dirindex += 1;
        }
        written
    }
}

fn mkqid(qtype: u8, path: u64) -> Qid {
    Qid { r#type: qtype, vers: 0, path }
}

pub fn confirm_write_check(input: &str) -> Result<(), String> {
    let a = AttrList::parse(input);
    if a.is_empty() {
        return Err("empty write".to_string());
    }
    if a.find_val("tag").is_none() {
        return Err("no tag".to_string());
    }
    let Some(ans) = a.find_val("answer") else {
        return Err("no answer".to_string());
    };
    if ans != "yes" && ans != "no" {
        return Err("bad answer".to_string());
    }
    Err("tag not found".to_string())
}

pub fn needkey_write_check(input: &str) -> Result<(), String> {
    let a = AttrList::parse(input);
    if a.is_empty() {
        return Err("empty write".to_string());
    }
    if a.find_val("tag").is_none() {
        return Err("no tag".to_string());
    }
    Err("tag not found".to_string())
}

impl<E: Env> Handler for FactotumFs<E> {
    type Aux = FsState;

    fn name(&self) -> &str {
        "factotum"
    }

    fn attach(&mut self, _fid: &mut Fid<FsState>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        Ok(mkqid(Qid::QTDIR, QROOT))
    }

    fn walk1(&mut self, fid: &mut Fid<FsState>, name: &[u8]) -> P9Result<Qid> {
        match fid.qid.path {
            QROOT => {
                if name == b"factotum" {
                    Ok(mkqid(Qid::QTDIR, QFACTOTUM))
                } else if name == b".." {
                    Ok(fid.qid)
                } else {
                    Err("not found".to_string())
                }
            }
            QFACTOTUM => {
                if name == b".." {
                    return Ok(mkqid(Qid::QTDIR, QROOT));
                }
                for entry in &DIRTAB {
                    if entry.name.as_bytes() == name {
                        return Ok(mkqid(Qid::QTFILE, entry.qid_path));
                    }
                }
                Err("not found".to_string())
            }
            _ => Err("cannot happen".to_string()),
        }
    }

    fn open(&mut self, fid: &mut Fid<FsState>, mode: u8) -> P9Result<(Qid, u32)> {
        const NEED: [u32; 4] = [4, 2, 6, 1];
        let uid = String::from_utf8_lossy(&fid.uid).into_owned();
        let slot = DIRTAB.iter().position(|e| e.qid_path == fid.qid.path);
        let perm = match slot {
            Some(i) => {
                if uid == self.config.owner {
                    DIRTAB[i].perm >> 6
                } else {
                    DIRTAB[i].perm
                }
            }
            None => 5,
        };
        let need = NEED[(mode & 3) as usize];
        if (mode & !(3 | OTRUNC)) != 0 || (perm & need) != need {
            return Err("permission denied".to_string());
        }
        if let Some(i) = slot
            && (DIRTAB[i].perm & DMEXCL) != 0
        {
            if self.inuse[i] {
                return Err("file in use".to_string());
            }
            self.inuse[i] = true;
        }
        fid.aux = Some(FsState::new(uid));
        Ok((fid.qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<FsState>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let Some(fss) = fid.aux.as_mut() else {
            return Err("bug in fsread".to_string());
        };
        match fid.qid.path {
            QROOT | QFACTOTUM => Ok(self.dir_read(fid.qid.path, offset, fss, buf)),
            QRPC => {
                let start = self.segment_start;
                let node = self.segment_node;
                let mut ctx = self.ctx();
                rpc_read_with_node(fss, &mut ctx, buf, start, node)
            }
            QCTL => {
                Ok(read_ctl_listing(&self.ring, &self.config.owner, self.config.askforkeys, fss, buf))
            }
            QPROTOLIST => Ok(read_proto_list(fss, buf, self.config.legacy)),
            QLOG => self.log.read_one(buf),
            QCONFIRM | QNEEDKEY => Ok(0),
            _ => Err("bug in fsread".to_string()),
        }
    }

    fn write(&mut self, fid: &mut Fid<FsState>, _offset: i64, data: &[u8]) -> P9Result<u32> {
        match fid.qid.path {
            QRPC => {
                let Some(fss) = fid.aux.as_mut() else {
                    return Err("bug in fswrite".to_string());
                };
                rpc_write(fss, data)
            }
            QCTL => {
                let text = String::from_utf8_lossy(data);
                let mut ctx = self.ctx();
                ctl_write(&mut ctx, &text, false)?;
                Ok(data.len() as u32)
            }
            QCONFIRM => {
                let text = String::from_utf8_lossy(data);
                confirm_write_check(&text)?;
                Ok(data.len() as u32)
            }
            QNEEDKEY => {
                let text = String::from_utf8_lossy(data);
                needkey_write_check(&text)?;
                Ok(data.len() as u32)
            }
            _ => Err("bug in fswrite".to_string()),
        }
    }

    fn stat(&mut self, fid: &Fid<FsState>) -> P9Result<Stat> {
        match fid.qid.path {
            QROOT => Ok(self.fill_stat("/", Qid::QTDIR, QROOT, DMDIR | 0o555)),
            QFACTOTUM => Ok(self.fill_stat("factotum", Qid::QTDIR, QFACTOTUM, DMDIR | 0o555)),
            other => {
                for entry in &DIRTAB {
                    if entry.qid_path == other {
                        return Ok(self.fill_stat(
                            entry.name,
                            Qid::QTFILE,
                            entry.qid_path,
                            entry.perm,
                        ));
                    }
                }
                Err("file not found".to_string())
            }
        }
    }

    fn clunked(&mut self, fid: Fid<FsState>) {
        if fid.is_open() {
            for (i, entry) in DIRTAB.iter().enumerate() {
                if entry.qid_path == fid.qid.path && (entry.perm & DMEXCL) != 0 {
                    self.inuse[i] = false;
                }
            }
        }
    }

    fn volatility(&self, fid: &Fid<FsState>) -> VolatilityClass {
        match fid.qid.path {
            QROOT | QFACTOTUM | QPROTOLIST => VolatilityClass::Immutable,
            QRPC | QCONFIRM | QLOG | QCTL | QNEEDKEY => VolatilityClass::Volatile,
            _ => VolatilityClass::Volatile,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{self, Read, Write};

    use r9_9p::{
        COMPOUND_OK, Exts, FID_CURRENT, Msg, NOFID, ORDWR, OREAD, OWRITE, VERSION,
        VERSION_EXTENDED, VolatilityClass, decode_ext_msg, encode_ext_msg, read_message, serve,
        write_message,
    };

    use super::*;
    use crate::cap::{self, SHA1_LEN};
    use crate::des::{self, DES_KEY_LEN};
    use crate::wire::{
        AUTH_AC, AUTH_AS, AUTH_TC, AUTH_TS, AUTHENTLEN, AuthInfo, Authenticator, CHALLEN,
        TICKETLEN, TICKREQLEN, Ticket, Ticketreq,
    };

    struct TestEnv {
        rng: u32,
        caphashes: Vec<[u8; SHA1_LEN]>,
        as_keys: BTreeMap<(String, String), [u8; DES_KEY_LEN]>,
        as_online: bool,
        dials: usize,
        files: BTreeMap<String, Vec<u8>>,
    }

    impl TestEnv {
        fn new() -> Self {
            Self {
                rng: 0x2026_0601,
                caphashes: Vec::new(),
                as_keys: BTreeMap::new(),
                as_online: true,
                dials: 0,
                files: BTreeMap::new(),
            }
        }

        fn add_user(&mut self, dom: &str, user: &str, pw: &str) {
            self.as_keys.insert((dom.to_string(), user.to_string()), des::passtokey(pw.as_bytes()));
        }
    }

    impl Env for TestEnv {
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
            self.caphashes.push(*hash);
            true
        }

        fn get_as_tickets(
            &mut self,
            _authdom: &str,
            trbuf: &[u8; TICKREQLEN],
        ) -> Result<[u8; 2 * TICKETLEN], String> {
            self.dials += 1;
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
                sess[i] = tr.chal[i] ^ (0x33 + i as u8);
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

        fn now_secs(&self) -> u32 {
            1_700_000_000
        }
        fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.files.get(path).cloned().ok_or_else(|| format!("{path}: not found"))
        }
        fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
            self.files.insert(path.to_string(), data.to_vec());
            Ok(())
        }
    }

    struct Duplex {
        in_buf: Vec<u8>,
        pos: usize,
        out_buf: Vec<u8>,
    }

    impl Duplex {
        fn from_msgs(msgs: &[Msg]) -> Self {
            let mut in_buf = Vec::new();
            for m in msgs {
                write_message(&mut in_buf, &m.to_vec().unwrap()).unwrap();
            }
            Self { in_buf, pos: 0, out_buf: Vec::new() }
        }

        fn replies(&self) -> Vec<Msg> {
            let mut cur = &self.out_buf[..];
            let mut out = Vec::new();
            while let Some(raw) = read_message(&mut cur, 16384).unwrap() {
                let (m, _) = Msg::decode(&raw).unwrap();
                out.push(m);
            }
            out
        }
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let rem = &self.in_buf[self.pos..];
            let n = rem.len().min(buf.len());
            buf[..n].copy_from_slice(&rem[..n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.out_buf.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn legacy_config() -> FactotumConfig {
        let mut config = FactotumConfig::new("glenda");
        config.legacy = true;
        config
    }

    fn rpc_fid(fs: &mut FactotumFs<TestEnv>, id: u32) -> Fid<FsState> {
        let mut fid = Fid::new(id);
        fid.uid = b"glenda".to_vec();
        fid.qid = mkqid(Qid::QTFILE, QRPC);
        fs.open(&mut fid, ORDWR).unwrap();
        fid
    }

    fn rpc_call(fs: &mut FactotumFs<TestEnv>, fid: &mut Fid<FsState>, req: &[u8]) -> Vec<u8> {
        fs.write(fid, 0, req).unwrap();
        let mut buf = vec![0u8; 4096];
        let n = fs.read(fid, 0, &mut buf).unwrap();
        buf.truncate(n);
        buf
    }

    #[test]
    fn rejects_start2_and_old_profile_verbs() {
        let mut fs = FactotumFs::new(FactotumConfig::new("test"), TestEnv::new());
        let mut fid = rpc_fid(&mut fs, 3);
        assert!(fs.write(&mut fid, 0, b"start2 proto=noise_ik role=server profile=test").is_err());

        let mut fid = rpc_fid(&mut fs, 4);
        fs.write(&mut fid, 0, b"start proto=noise_ik role=server dom=lab.r9").unwrap();
        assert!(fs.read(&mut fid, 0, &mut [0; 64]).is_err());

        let mut fid = rpc_fid(&mut fs, 5);
        fs.write(&mut fid, 0, b"start proto=noise_ik role=client profile=import").unwrap();
        assert!(fs.read(&mut fid, 0, &mut [0; 64]).is_err());
    }

    #[test]
    fn canonical_segmented_rpc_fails_before_any_reply_part_on_invalid_result() {
        use crate::rpc::segments::{Body, Kind};
        use crate::rpc::{Protocol, SegmentRole, local_segments};

        let mut fs = FactotumFs::new(FactotumConfig::new("test"), TestEnv::new());
        let mut ctx = fs.ctx();
        let rpc = local_segments(&mut ctx, "test".into(), |_, _, role, params| {
            assert_eq!(role, SegmentRole::Server);
            assert_eq!(params, "profile=test");
            Ok(Protocol::Server(Box::new(|msg1| {
                assert_eq!(msg1, &[9; 8001]);
                Ok((vec![7; 240], vec![0; 107]))
            })))
        });
        let msg1 = Body::new(Kind::Msg1, vec![9; 8001]).unwrap();
        assert!(rpc.server("profile=test", &msg1).is_err());
    }

    fn run_9p(fs: &mut FactotumFs<TestEnv>, reqs: &[Msg]) -> Vec<Msg> {
        let mut conn = Duplex::from_msgs(reqs);
        serve(&mut conn, fs).expect("9P serve");
        conn.replies()
    }

    fn decode_dir_entries(mut data: &[u8]) -> Vec<Stat> {
        let mut out = Vec::new();
        while !data.is_empty() {
            let (st, used) = Stat::decode(data).expect("valid stat");
            out.push(st);
            data = &data[used..];
        }
        out
    }

    #[test]
    fn ninep_tree_walk_stat_dirread_dmexcl_and_permissions() {
        let mut fs = FactotumFs::new(FactotumConfig::new("glenda"), TestEnv::new());
        let replies = run_9p(
            &mut fs,
            &[
                Msg::Tversion { tag: 0xffff, msize: 8192, version: VERSION.to_vec() },
                // Attach as owner ("glenda") on fid 1 and non-owner ("mallory") on fid 2.
                Msg::Tattach {
                    tag: 1,
                    fid: 1,
                    afid: NOFID,
                    uname: b"glenda".to_vec(),
                    aname: vec![],
                },
                Msg::Tattach {
                    tag: 2,
                    fid: 2,
                    afid: NOFID,
                    uname: b"mallory".to_vec(),
                    aname: vec![],
                },
                // Walk and read root dir.
                Msg::Twalk { tag: 3, fid: 1, newfid: 3, wname: vec![] },
                Msg::Topen { tag: 4, fid: 3, mode: OREAD },
                Msg::Tread { tag: 5, fid: 3, offset: 0, count: 4096 },
                // Walk into factotum/ and list its 6 files.
                Msg::Twalk { tag: 6, fid: 1, newfid: 4, wname: vec![b"factotum".to_vec()] },
                Msg::Topen { tag: 7, fid: 4, mode: OREAD },
                Msg::Tread { tag: 8, fid: 4, offset: 0, count: 4096 },
                // Stat factotum/rpc.
                Msg::Twalk {
                    tag: 9,
                    fid: 1,
                    newfid: 5,
                    wname: vec![b"factotum".to_vec(), b"rpc".to_vec()],
                },
                Msg::Tstat { tag: 10, fid: 5 },
                // Non-owner cannot write ctl (0644) or open log (0400|DMEXCL).
                Msg::Twalk {
                    tag: 11,
                    fid: 2,
                    newfid: 6,
                    wname: vec![b"factotum".to_vec(), b"ctl".to_vec()],
                },
                Msg::Topen { tag: 12, fid: 6, mode: OWRITE },
                Msg::Twalk {
                    tag: 13,
                    fid: 2,
                    newfid: 7,
                    wname: vec![b"factotum".to_vec(), b"log".to_vec()],
                },
                Msg::Topen { tag: 14, fid: 7, mode: OREAD },
                // Owner opens DMEXCL log on fid 8; second open on fid 9 must fail "file in use";
                // clunking fid 8 releases the lock so fid 9 succeeds.
                Msg::Twalk {
                    tag: 15,
                    fid: 1,
                    newfid: 8,
                    wname: vec![b"factotum".to_vec(), b"log".to_vec()],
                },
                Msg::Topen { tag: 16, fid: 8, mode: OREAD },
                Msg::Twalk {
                    tag: 17,
                    fid: 1,
                    newfid: 9,
                    wname: vec![b"factotum".to_vec(), b"log".to_vec()],
                },
                Msg::Topen { tag: 18, fid: 9, mode: OREAD },
                Msg::Tclunk { tag: 19, fid: 8 },
                Msg::Topen { tag: 20, fid: 9, mode: OREAD },
                // Partial walk (`factotum` succeeds, `nope` fails) -> Rwalk with 1 qid;
                // missing first element from root -> Rerror "not found".
                Msg::Twalk {
                    tag: 21,
                    fid: 1,
                    newfid: 10,
                    wname: vec![b"factotum".to_vec(), b"nope".to_vec()],
                },
                Msg::Twalk { tag: 22, fid: 1, newfid: 10, wname: vec![b"nope".to_vec()] },
                Msg::Twalk {
                    tag: 23,
                    fid: 1,
                    newfid: 11,
                    wname: vec![b"factotum".to_vec(), b"proto".to_vec()],
                },
                Msg::Topen { tag: 24, fid: 11, mode: OREAD },
                Msg::Tread { tag: 25, fid: 11, offset: 0, count: 4096 },
            ],
        );

        // Root dir has exactly ["factotum"].
        let Msg::Rread { data: root_data, .. } = &replies[5] else { panic!("expected Rread") };
        let root_ents = decode_dir_entries(root_data);
        assert_eq!(root_ents.len(), 1);
        assert_eq!(root_ents[0].name, b"factotum");
        assert_eq!(root_ents[0].qid.path, QFACTOTUM);
        assert_eq!(root_ents[0].mode, DMDIR | 0o555);

        // factotum/ dir has the 6 donor files in exact dirtab order.
        let Msg::Rread { data: f_data, .. } = &replies[8] else { panic!("expected Rread") };
        let f_ents = decode_dir_entries(f_data);
        let names: Vec<&[u8]> = f_ents.iter().map(|s| s.name.as_slice()).collect();
        assert_eq!(names, vec![&b"confirm"[..], b"needkey", b"ctl", b"rpc", b"proto", b"log"]);
        assert_eq!(f_ents[0].mode, DMEXCL | 0o600);
        assert_eq!(f_ents[5].mode, DMEXCL | 0o400);

        // Stat of rpc.
        let Msg::Rstat { stat, .. } = &replies[10] else { panic!("expected Rstat") };
        let (rpc_st, _) = Stat::decode(stat).unwrap();
        assert_eq!(rpc_st.qid.path, QRPC);
        assert_eq!(rpc_st.mode, 0o666);
        assert_eq!(rpc_st.uid, b"glenda");

        // Non-owner ctl OWRITE & log OREAD denied.
        assert!(matches!(&replies[12], Msg::Rerror { ename, .. } if ename == b"permission denied"));
        assert!(matches!(&replies[14], Msg::Rerror { ename, .. } if ename == b"permission denied"));

        // DMEXCL enforcement and release on Tclunk.
        assert!(matches!(&replies[16], Msg::Ropen { .. }));
        assert!(matches!(&replies[18], Msg::Rerror { ename, .. } if ename == b"file in use"));
        assert!(matches!(&replies[19], Msg::Rclunk { .. }));
        assert!(matches!(&replies[20], Msg::Ropen { .. }));

        // Partial walk and missing first element.
        assert!(matches!(&replies[21], Msg::Rwalk { wqid, .. } if wqid.len() == 1));
        assert!(matches!(&replies[22], Msg::Rerror { ename, .. } if ename == b"not found"));

        // proto list.
        let Msg::Rread { data: proto_data, .. } = &replies[25] else { panic!("expected Rread") };
        assert_eq!(proto_data, b"pass\n");
    }

    #[test]
    fn ninep_ctl_masks_secrets_and_runs_full_p9any_p9sk1_handshake_with_caphash() {
        let mut env = TestEnv::new();
        env.add_user("DEMO-harvey", "bootes", "server-secret-pw");
        env.add_user("DEMO-harvey", "norbert", "client-secret-pw");
        let mut fs = FactotumFs::new(legacy_config(), env);

        // Load keys via 9P write to /factotum/ctl, read back ctl, verify secret never leaks.
        let ctl_replies = run_9p(
            &mut fs,
            &[
                Msg::Tversion { tag: 0xffff, msize: 8192, version: VERSION.to_vec() },
                Msg::Tattach {
                    tag: 1,
                    fid: 1,
                    afid: NOFID,
                    uname: b"glenda".to_vec(),
                    aname: vec![],
                },
                Msg::Twalk {
                    tag: 2,
                    fid: 1,
                    newfid: 2,
                    wname: vec![b"factotum".to_vec(), b"ctl".to_vec()],
                },
                Msg::Topen { tag: 3, fid: 2, mode: ORDWR },
                Msg::Twrite {
                    tag: 4,
                    fid: 2,
                    offset: 0,
                    data:
                        b"key proto=p9sk1 dom=DEMO-harvey user=bootes !password=server-secret-pw\n"
                            .to_vec(),
                },
                Msg::Twrite {
                    tag: 5,
                    fid: 2,
                    offset: 72, // devmnt advances offset; ctl ignores non-zero offsets
                    data:
                        b"key proto=p9sk1 dom=DEMO-harvey user=norbert !password=client-secret-pw\n"
                            .to_vec(),
                },
                Msg::Tread { tag: 6, fid: 2, offset: 0, count: 4096 },
                Msg::Tread { tag: 7, fid: 2, offset: 120, count: 4096 },
            ],
        );
        assert!(matches!(&ctl_replies[4], Msg::Rwrite { .. }));
        assert!(matches!(&ctl_replies[5], Msg::Rwrite { .. }));
        let Msg::Rread { data: ctl_text, .. } = &ctl_replies[6] else { panic!("expected Rread") };
        let ctl_str = String::from_utf8(ctl_text.clone()).unwrap();
        assert!(ctl_str.contains("!password?"), "ctl must show masked !password?: {ctl_str}");
        assert!(!ctl_str.contains("server-secret-pw"), "ctl leaked server password: {ctl_str}");
        assert!(!ctl_str.contains("client-secret-pw"), "ctl leaked client password: {ctl_str}");
        let Msg::Rread { data: ctl_eof, .. } = &ctl_replies[7] else {
            panic!("expected EOF Rread")
        };
        assert!(ctl_eof.is_empty());

        // Now drive a complete p9any v1 -> p9sk1 client<->server handshake through Handler directly.
        let mut cfid = Fid::new(10);
        cfid.uid = b"glenda".to_vec();
        cfid.qid = mkqid(Qid::QTFILE, QRPC);
        fs.open(&mut cfid, ORDWR).unwrap();

        let mut sfid = Fid::new(11);
        sfid.uid = b"glenda".to_vec();
        sfid.qid = mkqid(Qid::QTFILE, QRPC);
        fs.open(&mut sfid, ORDWR).unwrap();

        let call = |fs: &mut FactotumFs<TestEnv>, fid: &mut Fid<FsState>, req: &[u8]| -> Vec<u8> {
            fs.write(fid, 0, req).expect("rpc write");
            let mut buf = vec![0u8; 4096];
            let n = fs.read(fid, 0, &mut buf).expect("rpc read");
            buf.truncate(n);
            buf
        };

        assert_eq!(call(&mut fs, &mut cfid, b"start proto=p9any role=client user=norbert"), b"ok");
        assert_eq!(call(&mut fs, &mut sfid, b"start proto=p9any role=server user=bootes"), b"ok");

        // Server -> Client: "p9sk1@DEMO-harvey\0"
        let protos = call(&mut fs, &mut sfid, b"read");
        assert_eq!(protos, b"ok p9sk1@DEMO-harvey\0");
        let mut w = b"write ".to_vec();
        w.extend_from_slice(&protos[3..]);
        assert_eq!(call(&mut fs, &mut cfid, &w), b"ok");

        // Client -> Server: "p9sk1 DEMO-harvey\0"
        let chosen = call(&mut fs, &mut cfid, b"read");
        assert_eq!(chosen, b"ok p9sk1 DEMO-harvey\0");
        let mut w = b"write ".to_vec();
        w.extend_from_slice(&chosen[3..]);
        assert_eq!(call(&mut fs, &mut sfid, &w), b"ok");

        // p9sk1 4-message exchange: cchal -> treq -> ticket+cauth -> sauth
        for step in 0..4 {
            let (src, dst) =
                if step % 2 == 0 { (&mut cfid, &mut sfid) } else { (&mut sfid, &mut cfid) };
            let msg = call(&mut fs, src, b"read");
            assert!(msg.starts_with(b"ok "), "step {step} read: {msg:?}");
            let mut w = b"write ".to_vec();
            w.extend_from_slice(&msg[3..]);
            assert_eq!(call(&mut fs, dst, &w), b"ok", "step {step} write");
        }

        assert_eq!(call(&mut fs, &mut cfid, b"read"), b"done haveai");
        assert_eq!(call(&mut fs, &mut sfid, b"read"), b"done haveai");

        let cai_raw = call(&mut fs, &mut cfid, b"authinfo");
        let sai_raw = call(&mut fs, &mut sfid, b"authinfo");
        assert!(cai_raw.starts_with(b"ok "));
        assert!(sai_raw.starts_with(b"ok "));
        let (cai, _) = AuthInfo::decode(&cai_raw[3..]).expect("client ai");
        let (sai, _) = AuthInfo::decode(&sai_raw[3..]).expect("server ai");
        assert_eq!(cai.cuid, b"norbert");
        assert_eq!(cai.suid, b"norbert");
        assert_eq!(sai.cuid, b"norbert");
        assert_eq!(sai.suid, b"norbert");
        assert_eq!(cai.secret.len(), 8);
        assert_eq!(
            cai.secret, sai.secret,
            "client and server must derive identical 8-byte DES secret"
        );

        // Verify both registered #¤/caphash MACs match devcap's HMAC-SHA1(from@to, key).
        assert_eq!(fs.env().caphashes.len(), 2);
        for (ai, hash) in [(&cai, &fs.env().caphashes[0]), (&sai, &fs.env().caphashes[1])] {
            let cap_s = String::from_utf8(ai.cap.clone()).unwrap();
            let (from_to, key) = cap_s.rsplit_once('@').expect("from@to@key");
            assert_eq!(from_to, "glenda@norbert");
            assert_eq!(&cap::hmac_sha1(from_to.as_bytes(), key.as_bytes()), hash);
        }
    }

    #[test]
    fn p9sk1_rejects_mismatched_challenges_even_with_valid_keys_and_types() {
        let srv_pw = "server-pw";
        let cli_pw = "client-pw";
        let srv_key = des::passtokey(srv_pw.as_bytes());
        let mut env = TestEnv::new();
        env.add_user("D", "bootes", srv_pw);
        env.add_user("D", "norbert", cli_pw);
        let mut fs = FactotumFs::new(legacy_config(), env);
        fs.ctl_write("key proto=p9sk1 dom=D user=bootes role=server !password=server-pw").unwrap();
        fs.ctl_write("key proto=p9sk1 dom=D user=norbert role=client !password=client-pw").unwrap();

        let call = |fs: &mut FactotumFs<TestEnv>, fid: &mut Fid<FsState>, req: &[u8]| -> Vec<u8> {
            fs.write(fid, 0, req).unwrap();
            let mut buf = vec![0u8; 4096];
            let n = fs.read(fid, 0, &mut buf).unwrap();
            buf.truncate(n);
            buf
        };

        // 1. Server must reject a validly encrypted AUTH_TS ticket whose chal != tr.chal.
        let mut sfid = Fid::new(20);
        sfid.uid = b"glenda".to_vec();
        sfid.qid = mkqid(Qid::QTFILE, QRPC);
        fs.open(&mut sfid, ORDWR).unwrap();
        assert_eq!(call(&mut fs, &mut sfid, b"start proto=p9sk1 role=server"), b"ok");
        assert_eq!(call(&mut fs, &mut sfid, b"write 12345678"), b"ok");
        let treq_msg = call(&mut fs, &mut sfid, b"read");
        let treq = Ticketreq::decode(treq_msg[3..].try_into().unwrap());
        let mut wrong_chal = treq.chal;
        wrong_chal[0] ^= 0xff;
        let sess_key = [1u8, 2, 3, 4, 5, 6, 7];
        let bad_ticket = Ticket {
            num: AUTH_TS,
            chal: wrong_chal,
            cuid: b"norbert".to_vec(),
            suid: b"norbert".to_vec(),
            key: sess_key,
        };
        let good_cauth = Authenticator { num: AUTH_AC, chal: treq.chal, id: 0 };
        let mut payload = b"write ".to_vec();
        payload.extend_from_slice(&bad_ticket.encode(Some(&srv_key)));
        payload.extend_from_slice(&good_cauth.encode(Some(&sess_key)));
        assert_eq!(call(&mut fs, &mut sfid, &payload), b"error auth server protocol botch");

        // 2. Client must reject a validly encrypted AUTH_AS authenticator whose chal != cchal.
        let mut cfid = Fid::new(21);
        cfid.uid = b"glenda".to_vec();
        cfid.qid = mkqid(Qid::QTFILE, QRPC);
        fs.open(&mut cfid, ORDWR).unwrap();
        assert_eq!(call(&mut fs, &mut cfid, b"start proto=p9sk1 role=client"), b"ok");
        let cchal_msg = call(&mut fs, &mut cfid, b"read");
        let mut cchal = [0u8; CHALLEN];
        cchal.copy_from_slice(&cchal_msg[3..3 + CHALLEN]);

        let mut sfid2 = Fid::new(22);
        sfid2.uid = b"glenda".to_vec();
        sfid2.qid = mkqid(Qid::QTFILE, QRPC);
        fs.open(&mut sfid2, ORDWR).unwrap();
        assert_eq!(call(&mut fs, &mut sfid2, b"start proto=p9sk1 role=server"), b"ok");
        let mut w = b"write ".to_vec();
        w.extend_from_slice(&cchal);
        assert_eq!(call(&mut fs, &mut sfid2, &w), b"ok");
        let treq_msg2 = call(&mut fs, &mut sfid2, b"read");
        let mut w = b"write ".to_vec();
        w.extend_from_slice(&treq_msg2[3..]);
        assert_eq!(call(&mut fs, &mut cfid, &w), b"ok");
        let tk_msg = call(&mut fs, &mut cfid, b"read");
        // Extract real session key by decrypting the server ticket.
        let ts_wire: [u8; TICKETLEN] = tk_msg[3..3 + TICKETLEN].try_into().unwrap();
        let ts = Ticket::decode(&ts_wire, Some(&srv_key));
        let mut wrong_cchal = cchal;
        wrong_cchal[7] ^= 0x80;
        let bad_sauth = Authenticator { num: AUTH_AS, chal: wrong_cchal, id: 0 };
        let mut w = b"write ".to_vec();
        w.extend_from_slice(&bad_sauth.encode(Some(&ts.key)));
        assert_eq!(call(&mut fs, &mut cfid, &w), b"error auth server protocol botch");
        // Sanity: the genuine authenticator succeeds!
        let ok_sauth = Authenticator { num: AUTH_AS, chal: cchal, id: 0 };
        let ok_wire: [u8; AUTHENTLEN] = ok_sauth.encode(Some(&ts.key));
        let mut w = b"write ".to_vec();
        w.extend_from_slice(&ok_wire);
        assert_eq!(call(&mut fs, &mut cfid, &w), b"ok");
    }

    #[test]
    fn default_factotum_fences_the_ticket_line_and_never_dials_authsrv() {
        let mut env = TestEnv::new();
        env.add_user("D", "bootes", "server-pw");
        env.add_user("D", "norbert", "client-pw");
        let mut fs = FactotumFs::new(FactotumConfig::new("glenda"), env);
        // Keys stay loadable (cpurc's ctl read-back), but they are inert.
        fs.ctl_write("key proto=p9sk1 dom=D user=bootes role=server !password=server-pw").unwrap();
        fs.ctl_write("key proto=p9sk1 dom=D user=bootes role=client !password=server-pw").unwrap();
        for (id, start) in [
            (30, &b"start proto=p9sk1 role=client"[..]),
            (31, b"start proto=p9sk1 role=server"),
            (32, b"start proto=p9any role=client"),
            (33, b"start proto=p9any role=server"),
        ] {
            let mut fid = rpc_fid(&mut fs, id);
            let reply = String::from_utf8(rpc_call(&mut fs, &mut fid, start)).unwrap();
            assert!(reply.starts_with("error proto p9"), "{reply}");
            assert!(reply.ends_with("start factotum with -L"), "{reply}");
        }
        assert_eq!(fs.env().dials, 0, "no ticket server may be dialled without -L");
        assert!(fs.env().caphashes.is_empty());
    }

    #[test]
    fn legacy_flag_lists_and_runs_the_ticket_line() {
        let mut fs = FactotumFs::new(legacy_config(), TestEnv::new());
        let mut fss = FsState::new("glenda".to_string());
        let mut buf = [0u8; 64];
        let n = read_proto_list(&mut fss, &mut buf, true);
        assert_eq!(&buf[..n], b"p9any\np9sk1\npass\n");
        fs.ctl_write("key proto=p9sk1 dom=D user=bootes role=server !password=pw").unwrap();
        let mut fid = rpc_fid(&mut fs, 40);
        assert_eq!(rpc_call(&mut fs, &mut fid, b"start proto=p9sk1 role=server"), b"ok");
    }

    fn run_extended(fs: &mut FactotumFs<TestEnv>, reqs: &[Msg]) -> (Msg, Vec<(Msg, Exts)>) {
        let mut stream = Vec::new();
        for (index, msg) in reqs.iter().enumerate() {
            let bytes = if index == 0 {
                msg.to_vec().expect("classic request")
            } else {
                encode_ext_msg(msg, &Exts::default()).expect("extended request")
            };
            stream.extend_from_slice(&bytes);
        }
        let mut conn = Duplex { in_buf: stream, pos: 0, out_buf: Vec::new() };
        serve(&mut conn, fs).expect("extended 9P serve");
        let mut rest = conn.out_buf.as_slice();
        let (version, took) = Msg::decode(rest).expect("Rversion");
        rest = &rest[took..];
        let mut replies = Vec::new();
        while !rest.is_empty() {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            let (msg, frame) = decode_ext_msg(&rest[..size]).expect("extended reply");
            replies.push((msg, frame.exts.clone()));
            rest = &rest[size..];
        }
        (version, replies)
    }

    fn attach_owner(tag: u16, fid: u32) -> Msg {
        Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: vec![] }
    }

    fn compound(ops: &[Msg]) -> Vec<u8> {
        let mut stream = Vec::new();
        for op in ops {
            stream.extend_from_slice(&op.to_vec().expect("compound op"));
        }
        stream
    }

    fn decode_results(stream: &[u8]) -> Vec<Msg> {
        let mut rest = stream;
        let mut out = Vec::new();
        while !rest.is_empty() {
            let (msg, took) = Msg::decode(rest).expect("compound result");
            out.push(msg);
            rest = &rest[took..];
        }
        out
    }

    #[test]
    fn extended_tversion_tlvs_and_node_volatility_classes() {
        let mut fs = FactotumFs::new(FactotumConfig::new("glenda"), TestEnv::new());
        let version =
            Msg::Tversion { tag: 0xffff, msize: 8192, version: VERSION_EXTENDED.to_vec() };
        let names: [&[u8]; 6] = [b"rpc", b"ctl", b"confirm", b"needkey", b"log", b"proto"];
        let mut reqs = vec![version, attach_owner(1, 1)];
        for (index, name) in names.iter().enumerate() {
            reqs.push(Msg::Twalk {
                tag: 2 + index as u16,
                fid: 1,
                newfid: 2 + index as u32,
                wname: vec![b"factotum".to_vec(), name.to_vec()],
            });
        }
        let (version_reply, replies) = run_extended(&mut fs, &reqs);
        assert!(
            matches!(&version_reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED),
            "{version_reply:?}"
        );
        assert!(matches!(replies[0].0, Msg::Rattach { .. }));
        assert_eq!(replies[0].1.qid_volatility.unwrap().class(), Some(VolatilityClass::Immutable));
        let expected = [
            VolatilityClass::Volatile,
            VolatilityClass::Volatile,
            VolatilityClass::Volatile,
            VolatilityClass::Volatile,
            VolatilityClass::Volatile,
            VolatilityClass::Immutable,
        ];
        for (index, class) in expected.into_iter().enumerate() {
            let (reply, exts) = &replies[1 + index];
            assert!(matches!(reply, Msg::Rwalk { .. }), "{reply:?}");
            assert_eq!(
                exts.qid_volatility.unwrap().class(),
                Some(class),
                "walk to {}",
                String::from_utf8_lossy(names[index])
            );
        }
    }

    #[test]
    fn compound_stat_and_read_safe_static_nodes() {
        let mut fs = FactotumFs::new(FactotumConfig::new("glenda"), TestEnv::new());
        let version =
            Msg::Tversion { tag: 0xffff, msize: 8192, version: VERSION_EXTENDED.to_vec() };
        let proto_ops = compound(&[
            Msg::Twalk {
                tag: 10,
                fid: 1,
                newfid: FID_CURRENT,
                wname: vec![b"factotum".to_vec(), b"proto".to_vec()],
            },
            Msg::Tstat { tag: 11, fid: FID_CURRENT },
            Msg::Topen { tag: 12, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 13, fid: FID_CURRENT, offset: 0, count: 4096 },
            Msg::Tclunk { tag: 14, fid: FID_CURRENT },
        ]);
        let root_ops = compound(&[
            Msg::Twalk { tag: 20, fid: 1, newfid: FID_CURRENT, wname: vec![] },
            Msg::Tstat { tag: 21, fid: FID_CURRENT },
            Msg::Topen { tag: 22, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 23, fid: FID_CURRENT, offset: 0, count: 4096 },
            Msg::Tclunk { tag: 24, fid: FID_CURRENT },
        ]);
        let (_, replies) = run_extended(
            &mut fs,
            &[
                version,
                attach_owner(1, 1),
                Msg::Tcompound { tag: 2, num_ops: 5, op_stream: proto_ops },
                Msg::Tcompound { tag: 3, num_ops: 5, op_stream: root_ops },
            ],
        );
        assert!(matches!(replies[0].0, Msg::Rattach { .. }));

        let cases: [(usize, &[u8], &[u8]); 2] = [(1, b"proto", b"pass\n"), (2, b"/", b"factotum")];
        for (index, expected_name, expected_data) in cases {
            let Msg::Rcompound { num_completed, status, result_stream, .. } = &replies[index].0
            else {
                panic!("expected Rcompound, got {:?}", replies[index].0);
            };
            assert_eq!((*num_completed, *status), (5, COMPOUND_OK));
            let results = decode_results(result_stream);
            assert_eq!(results.len(), 5);
            assert!(matches!(results[0], Msg::Rwalk { .. }));
            let Msg::Rstat { stat, .. } = &results[1] else {
                panic!("expected Rstat, got {:?}", results[1]);
            };
            let (record, _) = Stat::decode(stat).expect("stat record");
            assert_eq!(record.name.as_slice(), expected_name);
            assert!(matches!(results[2], Msg::Ropen { .. }));
            let Msg::Rread { data, .. } = &results[3] else {
                panic!("expected Rread, got {:?}", results[3]);
            };
            assert!(
                data.windows(expected_data.len()).any(|window| window == expected_data),
                "read {expected_data:?} in {:?}",
                String::from_utf8_lossy(data)
            );
            assert!(matches!(results[4], Msg::Rclunk { .. }));
        }
    }
}
