//! The exported `/mnt/mig` 9P2000 tree.
//!
//! ```text
//! /mnt/mig/ctl
//! /mnt/mig/status
//! /mnt/mig/sessions/new
//! /mnt/mig/sessions/<sid>/ctl
//! /mnt/mig/sessions/<sid>/mem
//! /mnt/mig/sessions/<sid>/snap
//! /mnt/mig/sessions/<sid>/status
//! ```
//!
//! Opening `sessions/new` allocates a frozen target session and returns its
//! `ctl` qid. Reads and writes use the session's `ctl` handlers, with an
//! initial reply of `sid <n>`, but `stat` still reports `new` and its qid.
//! The `mem` file stages 4 KiB pages at `offset = vpage_idx << 12`; `snap`
//! takes the encoded `R9PSNAP1` payload.

use std::collections::BTreeMap;

use port::migration_wire::{
    MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, ProcSnapHeader, RECLAIM_FLAG_LIVE_SWAP,
    RECLAIM_STATUS_COMMITTED, ReclaimSwapEntry, SnapFdPayload, SnapFdRecord, TreclaimBatchHdr,
};
use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

use crate::engine::{BeginRequest, MigTarget, ProcSnapshot, SessionState, ThreadUreg};
use crate::pager_stage::{PAGE_SIZE, PageSeal};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Node {
    Root,
    Ctl,
    Status,
    Sessions,
    NewSession,
    NewSessionOpened(u32),
    Session(u32),
    SessionCtl(u32),
    SessionMem(u32),
    SessionSnap(u32),
    SessionStatus(u32),
}

impl Node {
    fn is_dir(&self) -> bool {
        matches!(self, Node::Root | Node::Sessions | Node::Session(_))
    }

    fn path(&self) -> u64 {
        match self {
            Node::Root => 1,
            Node::Ctl => 2,
            Node::Status => 3,
            Node::Sessions => 4,
            Node::NewSession | Node::NewSessionOpened(_) => 5,
            Node::Session(sid) => 0x1000 + (*sid as u64) * 16,
            Node::SessionCtl(sid) => 0x1001 + (*sid as u64) * 16,
            Node::SessionMem(sid) => 0x1002 + (*sid as u64) * 16,
            Node::SessionSnap(sid) => 0x1003 + (*sid as u64) * 16,
            Node::SessionStatus(sid) => 0x1004 + (*sid as u64) * 16,
        }
    }

    fn qid(&self) -> Qid {
        Qid::new(if self.is_dir() { Qid::QTDIR } else { Qid::QTFILE }, 0, self.path())
    }

    fn parent(&self) -> Option<Node> {
        match self {
            Node::Root => None,
            Node::Ctl | Node::Status | Node::Sessions => Some(Node::Root),
            Node::NewSession | Node::NewSessionOpened(_) => Some(Node::Sessions),
            Node::Session(_) => Some(Node::Sessions),
            Node::SessionCtl(sid)
            | Node::SessionMem(sid)
            | Node::SessionSnap(sid)
            | Node::SessionStatus(sid) => Some(Node::Session(*sid)),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VfsSessionMeta {
    pub round: u32,
    pub key_generation: u32,
    pub next_seq: u64,
    pub reply: String,
}

pub struct MigFs<T: MigTarget> {
    target: T,
    meta: BTreeMap<u32, VfsSessionMeta>,
    snapshots: BTreeMap<u32, ProcSnapshot>,
    root_reply: String,
    draining: bool,
    handoff_key: [u8; 32],
    queued: Vec<String>,
}

impl<T: MigTarget> Drop for MigFs<T> {
    fn drop(&mut self) {
        self.handoff_key.fill(0);
        core::hint::black_box(&self.handoff_key);
    }
}

impl<T: MigTarget> MigFs<T> {
    pub fn new(target: T) -> Self {
        Self {
            target,
            meta: BTreeMap::new(),
            snapshots: BTreeMap::new(),
            root_reply: "migd 1\n".to_string(),
            draining: false,
            handoff_key: [0x5a; 32],
            queued: Vec::new(),
        }
    }

    pub fn target(&self) -> &T {
        &self.target
    }

    pub fn target_mut(&mut self) -> &mut T {
        &mut self.target
    }

    pub fn set_handoff_key(&mut self, key: [u8; 32]) {
        self.handoff_key = key;
    }

    fn meta(&mut self, sid: u32) -> &mut VfsSessionMeta {
        self.meta.entry(sid).or_default()
    }

    fn require_session(&self, sid: u32) -> Result<()> {
        if self.target.session_status(sid).is_some() {
            Ok(())
        } else {
            Err(format!("no migration session {sid}"))
        }
    }

    fn node_of(fid: &Fid<Node>) -> Node {
        fid.aux.clone().unwrap_or(Node::Root)
    }

    fn dir_entries(&self, node: &Node) -> Vec<(Vec<u8>, Node)> {
        match node {
            Node::Root => vec![
                (b"ctl".to_vec(), Node::Ctl),
                (b"status".to_vec(), Node::Status),
                (b"sessions".to_vec(), Node::Sessions),
            ],
            Node::Sessions => {
                let mut out = vec![(b"new".to_vec(), Node::NewSession)];
                let mut sids: Vec<u32> = self.meta.keys().copied().collect();
                sids.sort_unstable();
                sids.dedup();
                for sid in sids {
                    out.push((sid.to_string().into_bytes(), Node::Session(sid)));
                }
                out
            }
            Node::Session(sid) => vec![
                (b"ctl".to_vec(), Node::SessionCtl(*sid)),
                (b"mem".to_vec(), Node::SessionMem(*sid)),
                (b"snap".to_vec(), Node::SessionSnap(*sid)),
                (b"status".to_vec(), Node::SessionStatus(*sid)),
            ],
            _ => Vec::new(),
        }
    }

    fn stat_of(&self, node: &Node, uid: &[u8]) -> Stat {
        let dir = node.is_dir();
        let length = match node {
            Node::Ctl => self.root_reply.len() as i64,
            Node::Status => self.root_status().len() as i64,
            Node::SessionCtl(sid) => self.meta.get(sid).map_or(0, |m| m.reply.len()) as i64,
            Node::SessionStatus(sid) => {
                self.session_status_text(*sid).map_or(0, |s| s.len()) as i64
            }
            _ => 0,
        };
        Stat {
            r#type: 0,
            dev: 0,
            qid: node.qid(),
            mode: if dir { DMDIR | 0o555 } else { 0o660 },
            atime: 0,
            mtime: 0,
            length: if dir { 0 } else { length },
            name: node_name(node),
            uid: uid.to_vec(),
            gid: b"mig".to_vec(),
            muid: Vec::new(),
        }
    }

    fn dir_bytes(&self, node: &Node, uid: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for (name, child) in self.dir_entries(node) {
            let mut stat = self.stat_of(&child, uid);
            stat.name = name;
            let bytes = stat.to_vec().ok_or_else(|| "stat record too large".to_string())?;
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    fn root_status(&self) -> String {
        let mut out = format!(
            "sessions={} draining={} state=serving\n",
            self.meta.len(),
            u8::from(self.draining)
        );
        let mut sids: Vec<u32> = self.meta.keys().copied().collect();
        sids.sort_unstable();
        for sid in sids {
            if let Some(text) = self.session_status_text(sid) {
                out.push_str(&text);
            }
        }
        out
    }

    fn session_status_text(&self, sid: u32) -> Option<String> {
        let status = self.target.session_status(sid)?;
        Some(format!(
            "sid={sid} state={} rounds={} staged_pages={} overwritten_pages={} target_pid={}\n",
            status.state.as_str(),
            status.rounds,
            status.staged_pages,
            status.overwritten_pages,
            status.target_pid
        ))
    }

    fn root_ctl_write(&mut self, data: &[u8]) -> Result<u32> {
        let text = std::str::from_utf8(data).map_err(|_| "ctl: not UTF-8".to_string())?;
        let line = text.trim();
        if let Some(rest) = line.strip_prefix("migrate ") {
            self.queued.push(rest.to_string());
            self.root_reply = format!("queued {rest}\n");
        } else if line == "drain" || line.starts_with("drain ") {
            self.draining = true;
            self.root_reply = "draining\n".to_string();
        } else if line == "resume" {
            self.draining = false;
            self.root_reply = "serving\n".to_string();
        } else if line == "status" {
            self.root_reply = self.root_status();
        } else {
            return Err(format!("ctl: unknown command {line:?}"));
        }
        Ok(data.len() as u32)
    }

    fn session_ctl_write(&mut self, sid: u32, data: &[u8]) -> Result<u32> {
        self.require_session(sid)?;
        let text = std::str::from_utf8(data).map_err(|_| "ctl: not UTF-8".to_string())?;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            self.apply_session_ctl(sid, line)?;
        }
        Ok(data.len() as u32)
    }

    fn apply_session_ctl(&mut self, sid: u32, line: &str) -> Result<()> {
        let (cmd, rest) = match line.split_once(char::is_whitespace) {
            Some((cmd, rest)) => (cmd, rest.trim()),
            None => (line, ""),
        };
        let attrs = parse_attrs(rest);
        let reply = match cmd {
            "begin" => {
                let arch = match attrs.get("arch").copied() {
                    Some("x86_64") => MigArch::X86_64,
                    Some("aarch64") => MigArch::Aarch64,
                    Some(other) => return Err(format!("begin: unknown arch {other}")),
                    None => return Err("begin: missing arch=".to_string()),
                };
                let pid = parse_u32(attrs.get("pid"), 0)?;
                let sec_flags = parse_u32(attrs.get("sec_flags"), 0)?;
                let mm_epoch = parse_u64(attrs.get("mm_epoch"), 0)?;
                let ram_pages = parse_u64(attrs.get("ram_pages"), 0)?;
                if sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP) != 0 {
                    return Err("begin: process is private/noswap".to_string());
                }
                self.target.begin_session(
                    sid,
                    &BeginRequest { arch, pid, sec_flags, mm_epoch, ram_pages },
                )?;
                if let Some(key) = attrs.get("key") {
                    let mut key = parse_key(key)?;
                    let installed = self.target.install_key(sid, 0, key);
                    key.fill(0);
                    core::hint::black_box(&key);
                    installed?;
                }
                format!("sid {sid}\n")
            }
            "key" => {
                let generation = parse_u32(attrs.get("gen"), 0)?;
                let mut key = parse_key(attrs.get("key").copied().unwrap_or(""))?;
                let installed = self.target.install_key(sid, generation, key);
                key.fill(0);
                core::hint::black_box(&key);
                installed?;
                let meta = self.meta(sid);
                meta.key_generation = generation;
                format!("key {generation}\n")
            }
            "round" => {
                let round = parse_u32(attrs.get("round"), 0)?;
                self.meta(sid).round = round;
                format!("round {round}\n")
            }
            "reclaim" => {
                let nonce = parse_u64(attrs.get("nonce"), 0)?;
                let proof = parse_proof(attrs.get("proof").copied().unwrap_or(""))?;
                let server = parse_node_id(attrs.get("server").copied().unwrap_or(""))?;
                let entries = self.reclaim_entries_for(sid);
                if entries.len() > port::migration_wire::MAX_RECLAIM_BATCH as usize {
                    return Err("reclaim: too many stateful handles for one batch".to_string());
                }
                if entries.is_empty() {
                    "committed 0\n".to_string()
                } else {
                    let mut batch = TreclaimBatchHdr {
                        flags: RECLAIM_FLAG_LIVE_SWAP,
                        entry_count: entries.len() as u16,
                        batch_nonce: nonce,
                        src_node_id: server,
                        dst_node_id: self.target.node_id(),
                        handoff_proof: proof,
                    };
                    batch.handoff_proof = proof;
                    batch.validate().map_err(|e| format!("reclaim: {e:?}"))?;
                    let reply = self.target.reclaim(sid, &batch, &entries, &self.handoff_key)?;
                    if reply.status == RECLAIM_STATUS_COMMITTED {
                        format!("committed {}\n", reply.committed_count)
                    } else {
                        format!("aborted {}\n", reply.status)
                    }
                }
            }
            "commit" => {
                let pid = self.target.commit(sid)?;
                format!("committed {pid}\n")
            }
            "abort" => {
                let reason = if rest.is_empty() { "operator abort" } else { rest };
                self.target.abort(sid, reason)?;
                "aborted\n".to_string()
            }
            "status" => {
                self.session_status_text(sid).unwrap_or_else(|| "state=unknown\n".to_string())
            }
            other => return Err(format!("ctl: unknown command {other:?}")),
        };
        self.meta(sid).reply = reply;
        Ok(())
    }

    fn reclaim_entries_for(&self, sid: u32) -> Vec<ReclaimSwapEntry> {
        let Some(snapshot) = self.snapshots.get(&sid) else {
            return Vec::new();
        };
        let mut entries = Vec::new();
        for record in &snapshot.fds {
            if let SnapFdPayload::Stateful { handle, lease_generation, volatility, .. } =
                record.payload
            {
                entries.push(ReclaimSwapEntry {
                    fgrp_fd: record.fd,
                    volatility,
                    requested_lease_mode: 1,
                    handle,
                    expected_lease_gen: lease_generation,
                });
            }
        }
        entries
    }

    fn stage_mem(&mut self, sid: u32, offset: i64, data: &[u8]) -> Result<u32> {
        self.require_session(sid)?;
        if offset < 0 || !(offset as u64).is_multiple_of(PAGE_SIZE as u64) {
            return Err("mem: offset must be page aligned".to_string());
        }
        if data.is_empty() || !data.len().is_multiple_of(PAGE_SIZE) {
            return Err("mem: write whole 4 KiB pages".to_string());
        }
        let (key_generation, mut seq, round) = {
            let meta = self.meta(sid);
            let round = u16::try_from(meta.round).map_err(|_| "mem: round overflow".to_string())?;
            (meta.key_generation, meta.next_seq, round)
        };
        let base_vpage = (offset as u64) / (PAGE_SIZE as u64);
        for (i, chunk) in data.chunks_exact(PAGE_SIZE).enumerate() {
            let vpage = base_vpage
                .checked_add(i as u64)
                .ok_or_else(|| "mem: vpage overflow".to_string())?;
            let mut page = [0u8; PAGE_SIZE];
            page.copy_from_slice(chunk);
            let seal = PageSeal {
                vpage,
                plaintext: &page,
                session_id: sid,
                key_generation,
                seq_nonce: seq,
                pkt_page_idx: (i % 64) as u16,
                round,
            };
            let res = self.target.stage_page(sid, seal);
            page.fill(0);
            core::hint::black_box(&page);
            res?;
            seq = seq.wrapping_add(1);
        }
        self.meta(sid).next_seq = seq;
        Ok(data.len() as u32)
    }

    fn install_snapshot_bytes(&mut self, sid: u32, data: &[u8]) -> Result<u32> {
        self.require_session(sid)?;
        if data.len() < ProcSnapHeader::LEN {
            return Err("snap: shorter than ProcSnapHeader".to_string());
        }
        let header = ProcSnapHeader::decode(data).map_err(|e| format!("snap: {e:?}"))?;
        let total = header.stream_len();
        let limit = port::migration_wire::MAX_SNAP_BYTES;
        if total > limit as u64 {
            return Err(format!("snap: snapshot is {total} bytes, over the {limit}-byte one-write limit"));
        }
        if (data.len() as u64) < total {
            return Err(format!(
                "snap: snapshot is {total} bytes but the write carried {}; it must arrive in one write of at most {limit} bytes",
                data.len()
            ));
        }
        let (fds, ns_start) = self.decode_fds(&header, data)?;
        let ns_len = header.ns_blob_bytes as usize;
        let ns_end =
            ns_start.checked_add(ns_len).ok_or_else(|| "snap: ns_blob length overflow".to_string())?;
        if ns_end > data.len() {
            return Err("snap: ns_blob exceeds payload length".to_string());
        }
        let threads = (0..header.thread_count)
            .map(|i| ThreadUreg { tid: i as u32, ureg: Vec::new(), fpu: Vec::new() })
            .collect();
        let snapshot = ProcSnapshot {
            header,
            threads,
            fds,
            ns_blob: data[ns_start..ns_end].to_vec(),
            gpu: None,
            vm: None,
        };
        self.target.install_snapshot(sid, &snapshot)?;
        self.snapshots.insert(sid, snapshot);
        Ok(data.len() as u32)
    }

    fn decode_fds(
        &self,
        header: &ProcSnapHeader,
        data: &[u8],
    ) -> Result<(Vec<SnapFdRecord>, usize)> {
        let count = header.fd_count as usize;
        let start = ProcSnapHeader::LEN
            .checked_add(header.ureg_blob_bytes as usize)
            .ok_or_else(|| "snap: ureg_blob length overflow".to_string())?;
        let fds_bytes = count
            .checked_mul(SnapFdRecord::LEN)
            .ok_or_else(|| "snap: fd table size overflow".to_string())?;
        let end = start
            .checked_add(fds_bytes)
            .ok_or_else(|| "snap: fd table offset overflow".to_string())?;
        if end > data.len() {
            return Err("snap: truncated fd/ureg payload".to_string());
        }
        let mut fds = Vec::with_capacity(count);
        for i in 0..count {
            let at = start + i * SnapFdRecord::LEN;
            fds.push(
                SnapFdRecord::decode(&data[at..])
                    .map_err(|e| format!("snap: fd record {i}: {e:?}"))?,
            );
        }
        Ok((fds, end))
    }
}

impl<T: MigTarget> Handler for MigFs<T> {
    type Aux = Node;

    fn name(&self) -> &str {
        "migd"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Node::Root);
        Ok(Node::Root.qid())
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> Result<Qid> {
        let node = Self::node_of(fid);
        if name == b"." {
            return Ok(node.qid());
        }
        if name == b".." {
            let parent = node.parent().ok_or_else(|| "walk in non-directory".to_string())?;
            fid.aux = Some(parent.clone());
            return Ok(parent.qid());
        }
        let text = std::str::from_utf8(name).map_err(|_| "bad name".to_string())?;
        let child = match &node {
            Node::Root => match text {
                "ctl" => Node::Ctl,
                "status" => Node::Status,
                "sessions" => Node::Sessions,
                _ => return Err(format!("file does not exist: {text}")),
            },
            Node::Sessions if text == "new" => Node::NewSession,
            Node::Sessions => {
                let sid: u32 = text.parse().map_err(|_| format!("file does not exist: {text}"))?;
                self.require_session(sid)?;
                Node::Session(sid)
            }
            Node::Session(sid) => match text {
                "ctl" => Node::SessionCtl(*sid),
                "mem" => Node::SessionMem(*sid),
                "snap" => Node::SessionSnap(*sid),
                "status" => Node::SessionStatus(*sid),
                _ => return Err(format!("file does not exist: {text}")),
            },
            _ => return Err("walk in non-directory".to_string()),
        };
        fid.aux = Some(child.clone());
        Ok(child.qid())
    }

    fn open(&mut self, fid: &mut Fid<Node>, mode: u8) -> Result<(Qid, u32)> {
        match Self::node_of(fid) {
            Node::NewSession => {
                let sid = self.target.alloc_session();
                let meta = self.meta(sid);
                meta.reply = format!("sid {sid}\n");
                fid.aux = Some(Node::NewSessionOpened(sid));
                Ok((Node::SessionCtl(sid).qid(), 0))
            }
            _ => {
                let _ = mode;
                Ok((fid.qid, 0))
            }
        }
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if offset < 0 {
            return Err("bad offset".to_string());
        }
        let node = Self::node_of(fid);
        if node.is_dir() {
            let bytes = self.dir_bytes(&node, &fid.uid)?;
            let start = offset as usize;
            if start >= bytes.len() {
                return Ok(0);
            }
            let n = (bytes.len() - start).min(buf.len());
            buf[..n].copy_from_slice(&bytes[start..start + n]);
            return Ok(n);
        }
        let bytes: Vec<u8> = match node {
            Node::Ctl => self.root_reply.clone().into_bytes(),
            Node::Status => self.root_status().into_bytes(),
            Node::NewSessionOpened(sid) | Node::SessionCtl(sid) => {
                self.meta(sid).reply.clone().into_bytes()
            }
            Node::SessionStatus(sid) => {
                self.session_status_text(sid).unwrap_or_default().into_bytes()
            }
            Node::NewSession => return Err("open sessions/new to allocate".to_string()),
            Node::SessionMem(_) => return Err("mem is write-only".to_string()),
            Node::SessionSnap(_) => return Err("snap is write-only".to_string()),
            _ => return Err("not a file".to_string()),
        };
        let start = offset as usize;
        if start >= bytes.len() {
            return Ok(0);
        }
        let n = (bytes.len() - start).min(buf.len());
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Node>, offset: i64, data: &[u8]) -> Result<u32> {
        if offset < 0 {
            return Err("bad offset".to_string());
        }
        match Self::node_of(fid) {
            Node::Ctl => self.root_ctl_write(data),
            Node::NewSession => Err("open sessions/new to allocate".to_string()),
            Node::NewSessionOpened(sid) | Node::SessionCtl(sid) => {
                self.session_ctl_write(sid, data)
            }
            Node::SessionMem(sid) => self.stage_mem(sid, offset, data),
            Node::SessionSnap(sid) => {
                if offset != 0 {
                    return Err("snap: write from offset 0".to_string());
                }
                self.install_snapshot_bytes(sid, data)
            }
            _ => Err("not a writable file".to_string()),
        }
    }

    fn stat(&mut self, fid: &Fid<Node>) -> Result<Stat> {
        let node = Self::node_of(fid);
        Ok(self.stat_of(&node, &fid.uid))
    }
}

fn node_name(node: &Node) -> Vec<u8> {
    match node {
        Node::Root => b"/".to_vec(),
        Node::Ctl => b"ctl".to_vec(),
        Node::Status => b"status".to_vec(),
        Node::Sessions => b"sessions".to_vec(),
        Node::NewSession | Node::NewSessionOpened(_) => b"new".to_vec(),
        Node::Session(sid) => sid.to_string().into_bytes(),
        Node::SessionCtl(_) => b"ctl".to_vec(),
        Node::SessionMem(_) => b"mem".to_vec(),
        Node::SessionSnap(_) => b"snap".to_vec(),
        Node::SessionStatus(_) => b"status".to_vec(),
    }
}

fn parse_attrs(text: &str) -> BTreeMap<&str, &str> {
    let mut attrs = BTreeMap::new();
    for piece in text.split(|c: char| c.is_whitespace() || c == ',') {
        if let Some((key, value)) = piece.split_once('=') {
            attrs.insert(key, value);
        }
    }
    attrs
}

fn parse_u32(value: Option<&&str>, default: u32) -> Result<u32> {
    match value {
        None => Ok(default),
        Some(text) => match text.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).map_err(|_| format!("bad number {text}")),
            None => text.parse().map_err(|_| format!("bad number {text}")),
        },
    }
}

fn parse_u64(value: Option<&&str>, default: u64) -> Result<u64> {
    match value {
        None => Ok(default),
        Some(text) => match text.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("bad number {text}")),
            None => text.parse().map_err(|_| format!("bad number {text}")),
        },
    }
}

fn parse_key(text: &str) -> Result<[u8; 32]> {
    let bytes = parse_hex(text)?;
    bytes.try_into().map_err(|_| "key must be 32 bytes".to_string())
}

fn parse_proof(text: &str) -> Result<[u8; 32]> {
    parse_key(text).map_err(|_| "proof must be a 64-hex BLAKE3 output".to_string())
}

fn parse_node_id(text: &str) -> Result<[u8; 16]> {
    let bytes = parse_hex(text)?;
    bytes.try_into().map_err(|_| "node id must be 16 bytes".to_string())
}

fn parse_hex(text: &str) -> Result<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return Err("odd-length hex".to_string());
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let hi = (bytes[i] as char).to_digit(16).ok_or("bad hex")?;
        let lo = (bytes[i + 1] as char).to_digit(16).ok_or("bad hex")?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

/// A `status` line for one session, shared with the CLI.
pub fn status_line(
    state: SessionState,
    rounds: u32,
    staged: u64,
    overwritten: u64,
    pid: u32,
) -> String {
    format!(
        "state={} rounds={rounds} staged_pages={staged} overwritten_pages={overwritten} target_pid={pid}\n",
        state.as_str()
    )
}
