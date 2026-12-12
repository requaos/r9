//! The Phase 2 `/mnt/cpu` 9P handler.

#![forbid(unsafe_code)]

use r9_9p::{DMDIR, Fid, Handler, ORDWR, Qid, Result, Stat};

use crate::cpu_vfs::{CpuSession, CpuVfs, QCLONE, QSESSION, QSTATUS};

/// A node in `/mnt/cpu`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CpuNode {
    Root,
    Clone,
    Status,
    SessionDir(u64),
    SessionCtl(u64),
    SessionNote(u64),
}

impl CpuNode {
    fn is_dir(&self) -> bool {
        matches!(self, Self::Root | Self::SessionDir(_))
    }

    fn name(&self) -> String {
        match self {
            Self::Root => "cpu".to_string(),
            Self::Clone => "clone".to_string(),
            Self::Status => "status".to_string(),
            Self::SessionDir(sid) => sid.to_string(),
            Self::SessionCtl(_) => "ctl".to_string(),
            Self::SessionNote(_) => "note".to_string(),
        }
    }

    fn perm(&self) -> u32 {
        match self {
            Self::Root => DMDIR | 0o555,
            Self::Clone => 0o660,
            Self::Status => 0o440,
            Self::SessionDir(_) => DMDIR | 0o700,
            Self::SessionCtl(_) => 0o600,
            Self::SessionNote(_) => 0o200,
        }
    }
}

/// The `/mnt/cpu` handler.
pub struct CpuHandler {
    vfs: CpuVfs,
    replies: std::collections::HashMap<u64, String>,
    nonce_counter: u64,
}

impl CpuHandler {
    /// A namespace at `epoch`.
    pub fn new(epoch: u16) -> Self {
        Self {
            vfs: CpuVfs::new(epoch),
            replies: std::collections::HashMap::new(),
            nonce_counter: 1,
        }
    }

    /// The state machine behind the handler.
    pub fn vfs(&self) -> &CpuVfs {
        &self.vfs
    }

    fn qid(&self, node: &CpuNode) -> Qid {
        let path = match node {
            CpuNode::Root => 1,
            CpuNode::Clone => QCLONE,
            CpuNode::Status => QSTATUS,
            CpuNode::SessionDir(sid) => QSESSION + sid * 3,
            CpuNode::SessionCtl(sid) => CpuVfs::session_path(*sid, false),
            CpuNode::SessionNote(sid) => CpuVfs::session_path(*sid, true),
        };
        if node.is_dir() { Qid::new(Qid::QTDIR, 1, path) } else { Qid::new(Qid::QTFILE, 1, path) }
    }

    fn stat_node(&self, node: &CpuNode) -> Result<Stat> {
        let length = match node {
            CpuNode::Status => self.vfs.status(now_unix()).len() as i64,
            _ => 0,
        };
        Ok(Stat {
            r#type: 0,
            dev: 0,
            qid: self.qid(node),
            mode: node.perm(),
            atime: 0,
            mtime: 0,
            length,
            name: node.name().into_bytes(),
            uid: b"cpu".to_vec(),
            gid: b"cpu".to_vec(),
            muid: b"cpu".to_vec(),
        })
    }

    fn children(&self, node: &CpuNode) -> Result<Vec<CpuNode>> {
        Ok(match node {
            CpuNode::Root => {
                let mut out = vec![CpuNode::Clone, CpuNode::Status];
                for session in self.sessions() {
                    out.push(CpuNode::SessionDir(session.sid));
                }
                out
            }
            CpuNode::SessionDir(sid) => {
                vec![CpuNode::SessionCtl(*sid), CpuNode::SessionNote(*sid)]
            }
            _ => return Err("not a directory".into()),
        })
    }

    fn sessions(&self) -> Vec<CpuSession> {
        let mut out = Vec::new();
        let mut sid = 1;
        while let Some(session) = self.vfs.session(sid) {
            out.push(session.clone());
            sid += 1;
        }
        out
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn copy_out(data: &[u8], offset: i64, buf: &mut [u8]) -> Result<usize> {
    let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
    if offset > data.len() {
        return Err("bad offset".into());
    }
    let n = (data.len() - offset).min(buf.len());
    buf[..n].copy_from_slice(&data[offset..offset + n]);
    Ok(n)
}

impl Handler for CpuHandler {
    type Aux = CpuNode;

    fn name(&self) -> &str {
        "cpusrv"
    }

    fn attach(&mut self, fid: &mut Fid<CpuNode>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(CpuNode::Root);
        Ok(self.qid(&CpuNode::Root))
    }

    fn clone(&mut self, from: &Fid<CpuNode>, to: &mut Fid<CpuNode>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<CpuNode>, name: &[u8]) -> Result<Qid> {
        let from = fid.aux.clone().ok_or("unknown fid")?;
        let name = std::str::from_utf8(name).map_err(|_| "non-UTF8 name".to_string())?;
        let to = if name == ".." {
            match from {
                CpuNode::SessionDir(_) | CpuNode::SessionCtl(_) | CpuNode::SessionNote(_) => {
                    CpuNode::Root
                }
                _ => CpuNode::Root,
            }
        } else {
            self.children(&from)?
                .into_iter()
                .find(|n| n.name() == name)
                .ok_or_else(|| "file does not exist".to_string())?
        };
        fid.aux = Some(to.clone());
        Ok(self.qid(&to))
    }

    fn open(&mut self, fid: &mut Fid<CpuNode>, mode: u8) -> Result<(Qid, u32)> {
        let node = fid.aux.clone().ok_or("unknown fid")?;
        if node.is_dir() {
            return Err("is a directory".into());
        }
        if let CpuNode::Clone = node {
            let uid = u32::from_str_radix(
                std::str::from_utf8(&fid.uid)
                    .unwrap_or("0")
                    .trim_start_matches(|c: char| !c.is_ascii_digit()),
                10,
            )
            .unwrap_or(0);
            let mut nonce = [0u8; 16];
            nonce[..8].copy_from_slice(&self.nonce_counter.to_le_bytes());
            self.nonce_counter += 1;
            let sid = self.vfs.open_clone(
                uid,
                std::str::from_utf8(&fid.uid).unwrap_or("unknown"),
                [0u8; 16],
                now_unix(),
                nonce,
            );
            fid.aux = Some(CpuNode::SessionCtl(sid));
            let qid = self.qid(&CpuNode::SessionCtl(sid));
            return Ok((qid, 0));
        }
        if mode & 3 != 0 && mode & 3 != ORDWR && matches!(node, CpuNode::Status) {
            return Err("permission denied".into());
        }
        Ok((self.qid(&node), 0))
    }

    fn read(&mut self, fid: &mut Fid<CpuNode>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let node = fid.aux.clone().ok_or("unknown fid")?;
        match node {
            CpuNode::Status => {
                let text = self.vfs.status(now_unix());
                copy_out(text.as_bytes(), offset, buf)
            }
            CpuNode::SessionCtl(sid) => {
                let text = self.replies.get(&sid).cloned().unwrap_or_default();
                copy_out(text.as_bytes(), offset, buf)
            }
            _ => Err("permission denied".into()),
        }
    }

    fn write(&mut self, fid: &mut Fid<CpuNode>, offset: i64, data: &[u8]) -> Result<u32> {
        if offset != 0 {
            return Err("bad offset".into());
        }
        let node = fid.aux.clone().ok_or("unknown fid")?;
        let text = std::str::from_utf8(data).map_err(|_| "non-UTF8 ctl".to_string())?;
        match node {
            CpuNode::SessionCtl(sid) => {
                let reply = self.vfs.write_ctl(sid, text)?;
                self.replies.insert(sid, reply);
                Ok(data.len() as u32)
            }
            CpuNode::SessionNote(sid) => {
                self.vfs.write_note(sid, text)?;
                Ok(data.len() as u32)
            }
            _ => Err("permission denied".into()),
        }
    }

    fn stat(&mut self, fid: &Fid<CpuNode>) -> Result<Stat> {
        self.stat_node(fid.aux.as_ref().ok_or("unknown fid")?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_allocates_a_session_and_ctl_answers() {
        let mut handler = CpuHandler::new(4);
        let mut fid = Fid::new(1);
        handler.attach(&mut fid, b"glenda", b"").unwrap();
        handler.walk1(&mut fid, b"clone").unwrap();
        let (qid, _) = handler.open(&mut fid, ORDWR).unwrap();
        assert_eq!(qid.path, CpuVfs::session_path(1, false));
        assert_eq!(handler.write(&mut fid, 0, b"reverse-aead msize=65536 cmd=rio\n").unwrap(), 33);
        let mut buf = [0u8; 128];
        let n = handler.read(&mut fid, 0, &mut buf).unwrap();
        let text = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(text.starts_with("OK R9CPU1 sid=1 epoch=4"));

        let mut root = Fid::new(2);
        handler.attach(&mut root, b"glenda", b"").unwrap();
        handler.walk1(&mut root, b"status").unwrap();
        let n = handler.read(&mut root, 0, &mut buf).unwrap();
        let status = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(status.starts_with("1 "));

        let mut sid = Fid::new(3);
        handler.attach(&mut sid, b"glenda", b"").unwrap();
        handler.walk1(&mut sid, b"1").unwrap();
        handler.walk1(&mut sid, b"note").unwrap();
        assert_eq!(handler.write(&mut sid, 0, b"interrupt").unwrap(), 9);
    }
}
