//! The Phase 2 `/mnt/cpu` 9P handler.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Read as _;

use r9_9p::{DMDIR, Fid, Handler, OWRITE, Qid, Result, Stat};

use crate::cpu_vfs::{CpuSession, CpuVfs, QCLONE, QSTATUS};

const QSESSION_DIR: u64 = 0x1_0000_0000;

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
}

impl CpuHandler {
    /// A namespace at `epoch`.
    pub fn new(epoch: u16) -> Self {
        Self { vfs: CpuVfs::new(epoch), replies: std::collections::HashMap::new() }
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
            CpuNode::SessionDir(sid) => QSESSION_DIR.wrapping_add(*sid),
            CpuNode::SessionCtl(sid) => CpuVfs::session_path(*sid, false),
            CpuNode::SessionNote(sid) => CpuVfs::session_path(*sid, true),
        };
        if node.is_dir() { Qid::new(Qid::QTDIR, 1, path) } else { Qid::new(Qid::QTFILE, 1, path) }
    }

    fn check_session_owner(&self, sid: u64, fid: &Fid<CpuNode>) -> Result<()> {
        let session = self.vfs.session(sid).ok_or_else(|| "no such session".to_string())?;
        if fid.uid != session.uname.as_bytes() {
            return Err("permission denied".into());
        }
        Ok(())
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

    fn attach(&mut self, fid: &mut Fid<CpuNode>, uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        if fid.uid.is_empty() {
            fid.uid = uname.to_vec();
        }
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
                CpuNode::SessionCtl(sid) | CpuNode::SessionNote(sid) => CpuNode::SessionDir(sid),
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
            let uname = std::str::from_utf8(&fid.uid).unwrap_or("unknown");
            let uid = uname.parse::<u64>().unwrap_or(0);
            let mut nonce = [0u8; 16];
            let mut file =
                File::open("/dev/random").map_err(|_| "random unavailable".to_string())?;
            file.read_exact(&mut nonce).map_err(|_| "random unavailable".to_string())?;
            let sid = self.vfs.open_clone(uid, uname, [0u8; 16], now_unix(), nonce);
            fid.aux = Some(CpuNode::SessionCtl(sid));
            let qid = self.qid(&CpuNode::SessionCtl(sid));
            return Ok((qid, 0));
        }
        match node {
            CpuNode::Status => {
                if mode & 3 != 0 {
                    return Err("permission denied".into());
                }
            }
            CpuNode::SessionCtl(sid) => {
                self.check_session_owner(sid, fid)?;
            }
            CpuNode::SessionNote(sid) => {
                self.check_session_owner(sid, fid)?;
                if mode & 3 != OWRITE {
                    return Err("permission denied".into());
                }
            }
            _ => {}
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
                self.check_session_owner(sid, fid)?;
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
                self.check_session_owner(sid, fid)?;
                let reply = self.vfs.write_ctl(sid, text)?;
                self.replies.insert(sid, reply);
                Ok(data.len() as u32)
            }
            CpuNode::SessionNote(sid) => {
                self.check_session_owner(sid, fid)?;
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
    use r9_9p::ORDWR;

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
        assert!(handler.open(&mut root, ORDWR).is_err(), "status must be read-only");
        assert!(handler.open(&mut root, 0).is_ok());
        let n = handler.read(&mut root, 0, &mut buf).unwrap();
        let status = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(status.starts_with("1 "));

        let mut sid = Fid::new(3);
        handler.attach(&mut sid, b"glenda", b"").unwrap();
        let dir_qid = handler.walk1(&mut sid, b"1").unwrap();
        let note_qid = handler.walk1(&mut sid, b"note").unwrap();
        assert_ne!(dir_qid.path, note_qid.path, "session dir QID must not collide with note");
        assert!(handler.open(&mut sid, 0).is_err(), "note must be write-only");
        assert!(handler.open(&mut sid, OWRITE).is_ok());
        assert_eq!(handler.write(&mut sid, 0, b"interrupt").unwrap(), 9);

        // Another user must not read glenda's ctl or signal glenda's note.
        let mut mallory = Fid::new(4);
        handler.attach(&mut mallory, b"mallory", b"").unwrap();
        handler.walk1(&mut mallory, b"1").unwrap();
        handler.walk1(&mut mallory, b"ctl").unwrap();
        assert!(handler.open(&mut mallory, 0).is_err());
        assert!(handler.read(&mut mallory, 0, &mut buf).is_err());

        let mut mallory_note = Fid::new(5);
        handler.attach(&mut mallory_note, b"mallory", b"").unwrap();
        handler.walk1(&mut mallory_note, b"1").unwrap();
        handler.walk1(&mut mallory_note, b"note").unwrap();
        assert!(handler.open(&mut mallory_note, OWRITE).is_err());
        assert!(handler.write(&mut mallory_note, 0, b"kill").is_err());

        // Nonce must not be a predictable counter starting at 1.
        let nonce1 = handler.vfs().session(1).unwrap().term_cap_nonce;
        assert_ne!(nonce1, [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
}
