//! The 9P2000 server for a [`Archive`]: a tree built once, blocks read on
//! demand, and every mutation refused with the donor's words.

use r9_9p::{DMDIR, Fid, Handler, OEXEC, ORDWR, OREAD, OTRUNC, OWRITE, Qid, Result, Stat};

use crate::image::{Archive, Entry};

const EPERM: &str = "permission denied";
const ENOTDIR: &str = "not a directory";
const ENOEXIST: &str = "file does not exist";
const ERDONLY: &str = "read only file system";
const MAX_DEPTH: usize = 256;

struct Node {
    parent: u32,
    qid: Qid,
    entry: Entry,
    children: Vec<u32>,
}

/// A read-only paqfs tree served over 9P2000.
pub struct PaqFs {
    archive: Archive,
    nodes: Vec<Option<Node>>,
    debug: bool,
}

fn perm(user: &[u8], entry: &Entry, p: u32) -> bool {
    (entry.mode & (p << 6) != 0 && user == entry.uid)
        || (entry.mode & (p << 3) != 0 && user == entry.gid)
        || entry.mode & p != 0
}

impl PaqFs {
    /// Parse `archive` and build its directory tree.  A root that is a
    /// plain file is wrapped in a synthetic directory, as `paqfs.c` does.
    pub fn open(archive: Archive) -> Result<PaqFs, String> {
        let root = archive.root_entry()?;
        let mut fs = PaqFs { archive, nodes: Vec::new(), debug: false };
        if root.is_dir() {
            fs.build(root, 0, 0)?;
        } else {
            let synthetic = Entry {
                qid: 0,
                mode: root.mode | DMDIR | 0o111,
                mtime: root.mtime,
                length: 0,
                offset: 0,
                name: root.name.clone(),
                uid: root.uid.clone(),
                gid: root.gid.clone(),
            };
            let qid = Qid::new(Qid::QTDIR, 0, 0x1_0000_0000 + u64::from(root.qid));
            fs.nodes.push(Some(Node { parent: 0, qid, entry: synthetic, children: Vec::new() }));
            let child = fs.build(root, 0, 1)?;
            fs.nodes[0].as_mut().expect("root").children.push(child);
        }
        Ok(fs)
    }

    pub fn set_debug(&mut self, debug: bool) {
        self.debug = debug;
    }

    pub fn archive(&self) -> &Archive {
        &self.archive
    }

    fn build(&mut self, entry: Entry, parent: u32, depth: usize) -> Result<u32, String> {
        if depth > MAX_DEPTH {
            return Err("paqfs: directory nesting too deep".into());
        }
        let qid = entry.qid();
        let is_dir = entry.is_dir();
        let id = self.nodes.len() as u32;
        self.nodes.push(Some(Node { parent, qid, entry: entry.clone(), children: Vec::new() }));
        if is_dir {
            let children = self.archive.read_dir(&entry)?;
            for child in children {
                let child_id = self.build(child, id, depth + 1)?;
                if let Some(node) = self.nodes[id as usize].as_mut() {
                    node.children.push(child_id);
                }
            }
        }
        Ok(id)
    }

    fn node(&self, id: u32) -> Result<&Node> {
        self.nodes
            .get(id as usize)
            .and_then(|slot| slot.as_ref())
            .ok_or_else(|| ENOEXIST.to_string())
    }

    fn id_of(fid: &Fid<u32>) -> Result<u32> {
        fid.aux.ok_or_else(|| ENOEXIST.to_string())
    }

    fn stat_of(&self, id: u32) -> Result<Stat> {
        let node = self.node(id)?;
        Ok(Stat {
            r#type: 0,
            dev: 0,
            qid: node.qid,
            mode: node.entry.mode,
            atime: node.entry.mtime,
            mtime: node.entry.mtime,
            length: i64::from(node.entry.length),
            name: node.entry.name.clone(),
            uid: node.entry.uid.clone(),
            gid: node.entry.gid.clone(),
            muid: node.entry.uid.clone(),
        })
    }

    fn lookup(&self, id: u32, name: &[u8]) -> Result<u32> {
        let node = self.node(id)?;
        for &child in &node.children {
            if self.node(child).is_ok_and(|n| n.entry.name == name) {
                return Ok(child);
            }
        }
        Err(ENOEXIST.to_string())
    }

    fn dir_records(&self, id: u32) -> Result<Vec<Vec<u8>>> {
        let node = self.node(id)?;
        let mut records = Vec::with_capacity(node.children.len());
        for &child in &node.children {
            let stat = self.stat_of(child)?;
            records.push(stat.to_vec().ok_or("paqfs: stat record does not fit")?);
        }
        Ok(records)
    }

    fn read_dir(&self, id: u32, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let records = self.dir_records(id)?;
        let total: usize = records.iter().map(Vec::len).sum();
        let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        if offset >= total {
            return Ok(0);
        }
        let mut at = 0usize;
        let mut index = 0usize;
        while index < records.len() && at + records[index].len() <= offset {
            at += records[index].len();
            index += 1;
        }
        if at != offset {
            return Err("bad offset".into());
        }
        let mut n = 0usize;
        while index < records.len() && n + records[index].len() <= buf.len() {
            buf[n..n + records[index].len()].copy_from_slice(&records[index]);
            n += records[index].len();
            index += 1;
        }
        Ok(n)
    }
}

impl Handler for PaqFs {
    type Aux = u32;

    fn name(&self) -> &str {
        "paqfs"
    }

    fn attach(&mut self, fid: &mut Fid<u32>, uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(0);
        if self.debug {
            eprintln!("paqfs: attach uid {}", String::from_utf8_lossy(uname));
        }
        Ok(self.node(0)?.qid)
    }

    fn clone(&mut self, from: &Fid<u32>, to: &mut Fid<u32>) -> Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<u32>, name: &[u8]) -> Result<Qid> {
        let id = Self::id_of(fid)?;
        if name == b"." {
            return Ok(self.node(id)?.qid);
        }
        let node = self.node(id)?;
        if node.qid.r#type & Qid::QTDIR == 0 {
            return Err(ENOTDIR.to_string());
        }
        if !perm(&fid.uid, &node.entry, 1) {
            return Err(EPERM.to_string());
        }
        let next = if name == b".." { self.node(id)?.parent } else { self.lookup(id, name)? };
        let qid = self.node(next)?.qid;
        *fid.aux.as_mut().expect("walked fid has an aux") = next;
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<u32>, mode: u8) -> Result<(Qid, u32)> {
        let id = Self::id_of(fid)?;
        let node = self.node(id)?;
        let entry = &node.entry;
        if node.qid.is_dir() {
            if mode != OREAD {
                return Err(EPERM.into());
            }
            return Ok((node.qid, 0));
        }
        if mode & r9_9p::ORCLOSE != 0 || mode & OTRUNC != 0 {
            return Err(ERDONLY.into());
        }
        let access = mode & 3;
        if access == OWRITE || access == ORDWR {
            return Err(ERDONLY.into());
        }
        if access == OREAD && !perm(&fid.uid, entry, 4) {
            return Err(EPERM.into());
        }
        if access == OEXEC && !perm(&fid.uid, entry, 1) {
            return Err(EPERM.into());
        }
        Ok((node.qid, 0))
    }

    fn create(
        &mut self,
        fid: &mut Fid<u32>,
        name: &[u8],
        perm_bits: u32,
        mode: u8,
    ) -> Result<(Qid, u32)> {
        let _ = (fid, name, perm_bits, mode);
        Err(ERDONLY.into())
    }

    fn read(&mut self, fid: &mut Fid<u32>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let id = Self::id_of(fid)?;
        let node = self.node(id)?;
        if node.qid.is_dir() {
            self.read_dir(id, offset, buf)
        } else {
            self.archive.read_at(&node.entry, offset.max(0) as u64, buf)
        }
    }

    fn write(&mut self, fid: &mut Fid<u32>, offset: i64, data: &[u8]) -> Result<u32> {
        let _ = (fid, offset, data);
        Err(ERDONLY.into())
    }

    fn remove(&mut self, fid: &mut Fid<u32>) -> Result<()> {
        let _ = fid;
        Err(ERDONLY.into())
    }

    fn stat(&mut self, fid: &Fid<u32>) -> Result<Stat> {
        self.stat_of(Self::id_of(fid)?)
    }

    fn has_wstat(&self) -> bool {
        true
    }

    fn wstat(&mut self, fid: &mut Fid<u32>, stat: &Stat) -> Result<()> {
        let _ = (fid, stat);
        Err(ERDONLY.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &[u8], mode: u32, uid: &[u8], gid: &[u8]) -> Entry {
        Entry {
            qid: 1,
            mode,
            mtime: 0,
            length: 0,
            offset: 0,
            name: name.to_vec(),
            uid: uid.to_vec(),
            gid: gid.to_vec(),
        }
    }

    #[test]
    fn permissions_are_owner_group_other() {
        let file = entry(b"f", 0o640, b"glenda", b"staff");
        assert!(perm(b"glenda", &file, 4));
        assert!(perm(b"glenda", &file, 2));
        assert!(perm(b"staff", &file, 4));
        assert!(!perm(b"staff", &file, 2));
        assert!(!perm(b"wanda", &file, 4));
        assert!(!perm(b"wanda", &file, 2));
        assert!(!perm(b"wanda", &file, 1));
    }
}
