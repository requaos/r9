//! The in-memory tree and its 9P handler — Harvey's `ramfs.c` without
//! its C: a node array, fids that name nodes, and the donor's refusals.

use std::time::{SystemTime, UNIX_EPOCH};

use r9_9p::{
    DMDIR, DMEXCL, Fid, Handler, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE, Qid, Result, Stat,
    VolatilityClass,
};

/// `PATHMAX`: the longest path element a Plan 9 name may be.
pub const PATHMAX: usize = 16 * 1024;

/// The donor's memory bound, `Maxsize`: a file cannot grow past 768 MiB.
pub const MAX_FILE: u64 = 768 * 1024 * 1024;

const EPERM: &str = "permission denied";
const ENOTDIR: &str = "not a directory";
const ENOEXIST: &str = "file does not exist";
const EINUSE: &str = "file in use";
const EEXIST: &str = "file exists";
const EISDIR: &str = "file is a directory";
const ENOTOWNER: &str = "not owner";
const EISOPEN: &str = "file already open for I/O";
const EEXCL: &str = "exclusive use file already open";
const ENAME: &str = "illegal name";
const ENOTEMPTY: &str = "directory not empty";

/// What a fid carries: its node, whether it has been opened, and whether it
/// holds one of the node's open counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aux {
    pub node: u32,
    /// Opened by `Topen` or `Tcreate`; guards against `lib9p`'s `omode == -1`
    /// (`(-1 & 3) == OEXEC`) letting an unopened fid into `read`.
    pub open: bool,
    /// Counted in the node's `open`; directories opened for reading are
    /// not, as the donor does not count them.
    pub counted: bool,
    /// `ORCLOSE`: the node goes at clunk.
    pub rclose: bool,
}

struct Node {
    parent: u32,
    name: Vec<u8>,
    qid: Qid,
    mode: u32,
    atime: u32,
    mtime: u32,
    uid: Vec<u8>,
    gid: Vec<u8>,
    muid: Vec<u8>,
    data: Vec<u8>,
    children: Vec<u32>,
    open: u32,
}

/// An in-memory file tree served over 9P2000.
pub struct RamFs {
    nodes: Vec<Option<Node>>,
    next_path: u64,
    owner: Vec<u8>,
    debug: bool,
}

fn now() -> u32 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0)
}

fn perm(user: &[u8], node: &Node, p: u32) -> bool {
    // p is 1 exec, 2 write, 4 read; other, group and owner follow.
    (node.mode & (p << 6) != 0 && user == node.uid)
        || (node.mode & (p << 3) != 0 && user == node.gid)
        || node.mode & p != 0
}

fn valid_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= PATHMAX
        && name != b"."
        && name != b".."
        && !name.contains(&b'/')
        && !name.contains(&0)
}

impl RamFs {
    /// An empty tree with a root directory at mode `DMDIR|0775`, as the
    /// donor makes it.  The first attach names its owner.
    pub fn new() -> RamFs {
        let time = now();
        let root = Node {
            parent: 0,
            name: b".".to_vec(),
            qid: Qid::new(Qid::QTDIR, 0, 0),
            mode: DMDIR | 0o775,
            atime: time,
            mtime: time,
            uid: b"none".to_vec(),
            gid: b"none".to_vec(),
            muid: b"none".to_vec(),
            data: Vec::new(),
            children: Vec::new(),
            open: 0,
        };
        RamFs { nodes: vec![Some(root)], next_path: 1, owner: b"none".to_vec(), debug: false }
    }

    /// `-D`: trace the requests on stderr.
    pub fn set_debug(&mut self, debug: bool) {
        self.debug = debug;
    }

    fn node(&self, id: u32) -> Result<&Node> {
        self.nodes
            .get(id as usize)
            .and_then(|slot| slot.as_ref())
            .ok_or_else(|| ENOEXIST.to_string())
    }

    fn node_mut(&mut self, id: u32) -> Result<&mut Node> {
        self.nodes
            .get_mut(id as usize)
            .and_then(|slot| slot.as_mut())
            .ok_or_else(|| ENOEXIST.to_string())
    }

    fn id_of(fid: &Fid<Aux>) -> Result<u32> {
        fid.aux.map(|aux| aux.node).ok_or_else(|| ENOEXIST.to_string())
    }

    /// The directory entry of `id`.
    fn stat_of(&self, id: u32) -> Result<Stat> {
        let node = self.node(id)?;
        Ok(Stat {
            r#type: 0,
            dev: 0,
            qid: node.qid,
            mode: node.mode,
            atime: node.atime,
            mtime: node.mtime,
            length: node.data.len() as i64,
            name: node.name.clone(),
            uid: node.uid.clone(),
            gid: node.gid.clone(),
            muid: node.muid.clone(),
        })
    }

    fn lookup(&self, dir: u32, name: &[u8]) -> Result<u32> {
        let node = self.node(dir)?;
        for &child in &node.children {
            if self.node(child).is_ok_and(|c| c.name == name) {
                return Ok(child);
            }
        }
        Err(ENOEXIST.to_string())
    }

    fn unlink(&mut self, id: u32) -> Result<()> {
        let parent = self.node(id)?.parent;
        if let Ok(node) = self.node_mut(parent) {
            node.children.retain(|&c| c != id);
            node.mtime = now();
        }
        if let Some(slot) = self.nodes.get_mut(id as usize) {
            *slot = None;
        }
        Ok(())
    }

    fn remove_node(&mut self, id: u32, user: &[u8]) -> Result<()> {
        if id == 0 {
            return Err(EPERM.to_string());
        }
        let (parent, is_dir, empty) = {
            let node = self.node(id)?;
            (node.parent, node.mode & DMDIR != 0, node.children.is_empty())
        };
        if is_dir && !empty {
            return Err(ENOTEMPTY.to_string());
        }
        let parent_node = self.node(parent)?;
        if !perm(user, parent_node, 2) {
            return Err(EPERM.to_string());
        }
        self.unlink(id)
    }

    /// A clunk's `ORCLOSE`: the donor's `realremove` checks no permission
    /// again — the open or the create already did.
    fn remove_at_clunk(&mut self, id: u32) {
        if id == 0 {
            return;
        }
        let empty = self.node(id).map(|node| node.children.is_empty()).unwrap_or(false);
        if empty {
            let _ = self.unlink(id);
        }
    }

    fn create_node(
        &mut self,
        parent: u32,
        name: &[u8],
        perm_bits: u32,
        user: &[u8],
    ) -> Result<u32> {
        if !valid_name(name) {
            return Err(ENAME.to_string());
        }
        let parent_node = self.node(parent)?;
        if parent_node.mode & DMDIR == 0 {
            return Err(ENOTDIR.to_string());
        }
        if !perm(user, parent_node, 2) {
            return Err(EPERM.to_string());
        }
        if self.lookup(parent, name).is_ok() {
            return Err(EINUSE.to_string());
        }
        let (gid, muid, parent_mode) =
            (parent_node.gid.clone(), parent_node.muid.clone(), parent_node.mode);
        let mode = if perm_bits & DMDIR != 0 {
            (perm_bits & !0o777) | (parent_mode & perm_bits & 0o777)
        } else {
            (perm_bits & (!0o777 | 0o111)) | (parent_mode & perm_bits & 0o666)
        };
        let id = self.nodes.len() as u32;
        let time = now();
        let mut qid =
            Qid::new(if mode & DMDIR != 0 { Qid::QTDIR } else { Qid::QTFILE }, 0, self.next_path);
        self.next_path += 1;
        qid.vers = 0;
        self.nodes.push(Some(Node {
            parent,
            name: name.to_vec(),
            qid,
            mode,
            atime: time,
            mtime: time,
            uid: user.to_vec(),
            gid,
            muid,
            data: Vec::new(),
            children: Vec::new(),
            open: if mode & DMDIR != 0 { 0 } else { 1 },
        }));
        self.node_mut(parent)?.children.push(id);
        self.node_mut(parent)?.mtime = time;
        Ok(id)
    }

    fn write_node(&mut self, id: u32, offset: i64, data: &[u8]) -> Result<u32> {
        let offset = u64::try_from(offset).map_err(|_| "bad offset".to_string())?;
        let append = self.node(id)?.mode & r9_9p::DMAPPEND != 0;
        let node = self.node_mut(id)?;
        if node.mode & DMDIR != 0 {
            return Err(EISDIR.to_string());
        }
        let at = if append { node.data.len() as u64 } else { offset };
        let end = at.checked_add(data.len() as u64).ok_or("write too big")?;
        if end > MAX_FILE {
            return Err("write too big".to_string());
        }
        let end = end as usize;
        if end > node.data.len() {
            node.data.resize(end, 0);
        }
        let at = at as usize;
        node.data[at..end].copy_from_slice(data);
        node.qid.vers = node.qid.vers.wrapping_add(1);
        node.mtime = now();
        Ok(data.len() as u32)
    }

    /// The stat(5) records of a directory as one byte run, in creation
    /// order, as `ramfs` lists its array.
    fn dir_bytes(&self, id: u32) -> Result<Vec<Vec<u8>>> {
        let node = self.node(id)?;
        let mut records = Vec::with_capacity(node.children.len());
        for &child in &node.children {
            let stat = self.stat_of(child)?;
            records.push(stat.to_vec().ok_or("stat record does not fit")?);
        }
        Ok(records)
    }

    fn read_node(&mut self, id: u32, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let is_dir = self.node(id)?.mode & DMDIR != 0;
        if is_dir {
            let records = self.dir_bytes(id)?;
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
            if n > 0 {
                self.node_mut(id)?.atime = now();
            }
            Ok(n)
        } else {
            let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
            let node = self.node(id)?;
            if offset >= node.data.len() {
                return Ok(0);
            }
            let n = (node.data.len() - offset).min(buf.len());
            buf[..n].copy_from_slice(&node.data[offset..offset + n]);
            self.node_mut(id)?.atime = now();
            Ok(n)
        }
    }

    fn wstat_node(&mut self, fid: &Fid<Aux>, id: u32, stat: &Stat) -> Result<()> {
        if id == 0 && stat.name.first().is_some_and(|&b| b != 0) {
            return Err(EPERM.to_string());
        }
        // Length: write permission on the file, bounded to MAX_FILE; refused on directories.
        if stat.length != -1 {
            let node = self.node(id)?;
            if node.mode & DMDIR != 0 {
                return Err(EPERM.to_string());
            }
            if stat.length < 0 {
                return Err("bad length".into());
            }
            if (stat.length as u64) > MAX_FILE {
                return Err("write too big".into());
            }
            if stat.length != node.data.len() as i64 && !perm(&fid.uid, node, 2) {
                return Err(EPERM.to_string());
            }
        }
        // Name: write permission in the parent, and a unique name.
        if !stat.name.is_empty() && self.node(id)?.name != stat.name {
            if !valid_name(&stat.name) {
                return Err(ENAME.to_string());
            }
            let parent = self.node(id)?.parent;
            let parent_node = self.node(parent)?;
            if !perm(&fid.uid, parent_node, 2) {
                return Err(EPERM.to_string());
            }
            if let Ok(existing) = self.lookup(parent, &stat.name)
                && existing != id
            {
                return Err(EEXIST.to_string());
            }
        }
        // Mode and mtime: owner or group leader.
        let owner = {
            let node = self.node(id)?;
            fid.uid == node.uid || fid.uid == node.gid
        };
        if !owner
            && ((stat.mode != u32::MAX && stat.mode != self.node(id)?.mode)
                || (stat.mtime != u32::MAX && stat.mtime != self.node(id)?.mtime))
        {
            return Err(ENOTOWNER.to_string());
        }
        // Group: the owner, or the leader of both groups.
        if !stat.gid.is_empty() && self.node(id)?.gid != stat.gid {
            let node = self.node(id)?;
            let leader = fid.uid == node.uid || (fid.uid == node.gid && fid.uid == stat.gid);
            if !leader {
                return Err(ENOTOWNER.to_string());
            }
        }

        let parent = self.node(id)?.parent;
        {
            let node = self.node_mut(id)?;
            if stat.mode != u32::MAX {
                node.mode = (stat.mode & !DMDIR) | (node.mode & DMDIR);
            }
            if stat.mtime != u32::MAX {
                node.mtime = stat.mtime;
            }
            if !stat.name.is_empty() {
                node.name = stat.name.clone();
            }
            if !stat.gid.is_empty() {
                node.gid = stat.gid.clone();
            }
            if stat.length != -1 && stat.length != node.data.len() as i64 {
                node.data.resize(stat.length as usize, 0);
                node.qid.vers = node.qid.vers.wrapping_add(1);
            }
        }
        if let Ok(parent_node) = self.node_mut(parent) {
            parent_node.mtime = now();
        }
        Ok(())
    }
}

impl Default for RamFs {
    fn default() -> RamFs {
        RamFs::new()
    }
}

impl Handler for RamFs {
    type Aux = Aux;

    fn name(&self) -> &str {
        "ramfs"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        let user = if uname.is_empty() { b"none".to_vec() } else { uname.to_vec() };
        if self.owner == b"none" {
            self.owner.clone_from(&user);
            if let Some(root) = self.nodes[0].as_mut()
                && root.uid == b"none"
            {
                root.uid.clone_from(&user);
                root.gid.clone_from(&user);
                root.muid.clone_from(&user);
            }
        }
        fid.aux = Some(Aux { node: 0, open: false, counted: false, rclose: false });
        if self.debug {
            eprintln!("ramfs: attach uid {}", String::from_utf8_lossy(&user));
        }
        Ok(self.node(0)?.qid)
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        let id = Self::id_of(fid)?;
        if name == b"." {
            return Ok(self.node(id)?.qid);
        }
        let node = self.node(id)?;
        if node.mode & DMDIR == 0 {
            return Err(ENOTDIR.to_string());
        }
        if !perm(&fid.uid, node, 1) {
            return Err(EPERM.to_string());
        }
        let next = if name == b".." { self.node(id)?.parent } else { self.lookup(id, name)? };
        let qid = self.node(next)?.qid;
        self.node_mut(id)?.atime = now();
        let aux = fid.aux.as_mut().expect("walked fid has an aux");
        aux.node = next;
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        if fid.is_open() || fid.aux.is_some_and(|aux| aux.open) {
            return Err(EISOPEN.to_string());
        }
        if mode & !(3 | OTRUNC | r9_9p::OCEXEC | ORCLOSE) != 0 {
            return Err(EPERM.to_string());
        }
        let id = Self::id_of(fid)?;
        let (is_dir, excl, append, node_qid) = {
            let node = self.node(id)?;
            (
                node.mode & DMDIR != 0,
                node.mode & DMEXCL != 0,
                node.mode & r9_9p::DMAPPEND != 0,
                node.qid,
            )
        };
        if excl && self.node(id)?.open > 0 {
            return Err(EEXCL.to_string());
        }
        if is_dir {
            if mode != OREAD || !perm(&fid.uid, self.node(id)?, 4) {
                return Err(EPERM.to_string());
            }
            if let Some(aux) = fid.aux.as_mut() {
                aux.open = true;
            }
            return Ok((node_qid, 0));
        }
        let mut rclose = false;
        if mode & ORCLOSE != 0 {
            if id == 0 {
                return Err(EPERM.to_string());
            }
            let parent = self.node(id)?.parent;
            if !perm(&fid.uid, self.node(parent)?, 2) {
                return Err(EPERM.to_string());
            }
            rclose = true;
        }
        let trunc = mode & OTRUNC != 0;
        let access = mode & 3;
        let write = access == OWRITE || access == ORDWR || trunc;
        if write && !perm(&fid.uid, self.node(id)?, 2) {
            return Err(EPERM.to_string());
        }
        if (access == OREAD || access == ORDWR) && !perm(&fid.uid, self.node(id)?, 4) {
            return Err(EPERM.to_string());
        }
        if access == 3 && !perm(&fid.uid, self.node(id)?, 1) {
            return Err(EPERM.to_string());
        }
        if trunc && !append {
            let node = self.node_mut(id)?;
            node.data.clear();
            node.qid.vers = node.qid.vers.wrapping_add(1);
        }
        self.node_mut(id)?.open += 1;
        let qid = self.node(id)?.qid;
        if let Some(aux) = fid.aux.as_mut() {
            aux.open = true;
            aux.counted = true;
            aux.rclose = rclose;
        }
        if self.debug {
            eprintln!("ramfs: open fid {} mode {mode:#x}", fid.number);
        }
        Ok((qid, 0))
    }

    fn create(
        &mut self,
        fid: &mut Fid<Aux>,
        name: &[u8],
        perm_bits: u32,
        mode: u8,
    ) -> Result<(Qid, u32)> {
        if fid.is_open() || fid.aux.is_some_and(|aux| aux.open) {
            return Err(EISOPEN.to_string());
        }
        if mode & !(3 | OTRUNC | r9_9p::OCEXEC | ORCLOSE) != 0 {
            return Err(EPERM.to_string());
        }
        let is_dir = perm_bits & DMDIR != 0;
        if is_dir && mode != OREAD {
            return Err(EPERM.to_string());
        }
        let parent = Self::id_of(fid)?;
        let id = self.create_node(parent, name, perm_bits, &fid.uid)?;
        if !is_dir {
            let node = self.node_mut(id)?;
            node.open = node.open.max(1);
        }
        let qid = self.node(id)?.qid;
        if let Some(aux) = fid.aux.as_mut() {
            aux.node = id;
            aux.open = true;
            aux.counted = !is_dir;
            aux.rclose = !is_dir && (mode & ORCLOSE != 0);
        }
        if self.debug {
            eprintln!("ramfs: create {}", String::from_utf8_lossy(name));
        }
        Ok((qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if !fid.aux.is_some_and(|aux| aux.open) {
            return Err("file not open".into());
        }
        let id = Self::id_of(fid)?;
        self.read_node(id, offset, buf)
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        if !fid.aux.is_some_and(|aux| aux.open) {
            return Err("file not open".into());
        }
        let id = Self::id_of(fid)?;
        self.write_node(id, offset, data)
    }

    fn remove(&mut self, fid: &mut Fid<Aux>) -> Result<()> {
        let id = Self::id_of(fid)?;
        let node = self.node(id)?;
        if node.mode & DMDIR != 0 && !node.children.is_empty() {
            return Err(ENOTEMPTY.to_string());
        }
        if id == 0 {
            return Err(EPERM.to_string());
        }
        self.remove_node(id, &fid.uid)
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        self.stat_of(Self::id_of(fid)?)
    }

    fn has_wstat(&self) -> bool {
        true
    }

    fn wstat(&mut self, fid: &mut Fid<Aux>, stat: &Stat) -> Result<()> {
        let id = Self::id_of(fid)?;
        self.wstat_node(fid, id, stat)
    }

    fn clunked(&mut self, fid: Fid<Aux>) {
        let Some(aux) = fid.aux else { return };
        if aux.counted
            && let Some(Some(node)) = self.nodes.get_mut(aux.node as usize)
        {
            node.open = node.open.saturating_sub(1);
        }
        if aux.rclose {
            self.remove_at_clunk(aux.node);
        }
    }

    fn volatility(&self, _fid: &Fid<Aux>) -> VolatilityClass {
        VolatilityClass::Leased
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Fid, Stat};

    fn attached(user: &[u8]) -> (RamFs, Fid<Aux>) {
        let mut fs = RamFs::new();
        let mut fid = Fid::new(1);
        fid.uid = user.to_vec();
        fs.attach(&mut fid, user, b"").unwrap();
        (fs, fid)
    }

    fn at(node: u32, user: &[u8]) -> Fid<Aux> {
        let mut fid = Fid::new(node + 100);
        fid.uid = user.to_vec();
        fid.aux = Some(Aux { node, open: false, counted: false, rclose: false });
        fid
    }

    fn make_child(fs: &mut RamFs, parent: u32, name: &[u8], perm: u32, mode: u8) -> Fid<Aux> {
        let mut fid = at(parent, b"glenda");
        fs.create(&mut fid, name, perm, mode).unwrap();
        fid
    }

    fn walk(fs: &mut RamFs, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        fs.walk1(fid, name)
    }

    #[test]
    fn a_new_tree_is_a_root_directory_of_its_attacher() {
        let (mut fs, fid) = attached(b"glenda");
        assert_eq!(fid.aux, Some(Aux { node: 0, open: false, counted: false, rclose: false }));
        let stat = fs.stat(&fid).unwrap();
        assert_eq!(stat.name, b".");
        assert_eq!(stat.mode, DMDIR | 0o775);
        assert_eq!(
            (stat.uid.as_slice(), stat.gid.as_slice()),
            (b"glenda".as_slice(), b"glenda".as_slice())
        );
        assert!(stat.qid.is_dir());
        assert_eq!(stat.length, 0);
    }

    #[test]
    fn create_write_read_and_holes_are_zero() {
        let (mut fs, _root) = attached(b"glenda");
        let mut file = make_child(&mut fs, 0, b"f", 0o666, ORDWR);
        assert_eq!(fs.write(&mut file, 0, b"hello").unwrap(), 5);
        assert_eq!(fs.write(&mut file, 10, b"!").unwrap(), 1);
        let mut buf = [0xaa; 11];
        assert_eq!(fs.read(&mut file, 0, &mut buf).unwrap(), 11);
        assert_eq!(&buf, b"hello\0\0\0\0\0!");
        assert_eq!(fs.stat(&file).unwrap().length, 11);
        assert_eq!(fs.read(&mut file, 11, &mut buf).unwrap(), 0);
        assert_eq!(fs.read(&mut file, 100, &mut buf).unwrap(), 0);
        assert_eq!(fs.write(&mut file, -1, b"x").unwrap_err(), "bad offset");
    }

    #[test]
    fn append_ignores_the_offset() {
        let (mut fs, _root) = attached(b"glenda");
        let mut file = make_child(&mut fs, 0, b"log", 0o666 | r9_9p::DMAPPEND, OWRITE);
        fs.write(&mut file, 99, b"one").unwrap();
        fs.write(&mut file, 0, b"two").unwrap();
        let mut reader = fs_fid(&file);
        let mut buf = [0; 6];
        fs.read(&mut reader, 0, &mut buf).unwrap();
        assert_eq!(&buf, b"onetwo");
    }

    fn fs_fid(fid: &Fid<Aux>) -> Fid<Aux> {
        let mut copy = Fid::new(99);
        copy.aux = fid.aux;
        copy.omode = OREAD as i8;
        copy
    }

    #[test]
    fn truncation_empties_and_bumps_the_version() {
        let (mut fs, _root) = attached(b"glenda");
        let mut file = make_child(&mut fs, 0, b"f", 0o666, OWRITE);
        fs.write(&mut file, 0, b"bytes").unwrap();
        let before = fs.stat(&file).unwrap().qid.vers;
        fs.clunked(file);
        let mut file = at(1, b"glenda");
        fs.open(&mut file, OWRITE | OTRUNC).unwrap();
        assert_eq!(fs.stat(&file).unwrap().length, 0);
        assert_ne!(fs.stat(&file).unwrap().qid.vers, before);
        assert_eq!(fs.read(&mut file, 0, &mut [0; 4]).unwrap(), 0);
    }

    #[test]
    fn exclusive_and_orclose_follow_the_donor() {
        let (mut fs, _root) = attached(b"glenda");
        let x = make_child(&mut fs, 0, b"x", 0o666 | DMEXCL, OREAD);
        let mut second = at(1, b"glenda");
        assert_eq!(fs.open(&mut second, OREAD).unwrap_err(), EEXCL);
        fs.clunked(x);
        let mut third = at(1, b"glenda");
        assert!(fs.open(&mut third, OREAD).is_ok());
    }

    #[test]
    fn orclose_removes_at_clunk() {
        let (mut fs, _root) = attached(b"glenda");
        let gone = make_child(&mut fs, 0, b"gone", 0o666, OREAD | ORCLOSE);
        assert!(fs.stat(&gone).is_ok());
        fs.clunked(gone);
        let mut root = at(0, b"glenda");
        assert_eq!(walk(&mut fs, &mut root, b"gone").unwrap_err(), ENOEXIST);
    }

    #[test]
    fn walk_dot_dotdot_and_deep_names() {
        let (mut fs, _root) = attached(b"glenda");
        for name in [b"a".as_slice(), b"b", b"c"] {
            let _ = make_child(&mut fs, 0, name, DMDIR | 0o777, OREAD);
        }
        let mut dir = at(0, b"glenda");
        assert_eq!(walk(&mut fs, &mut dir, b"a").unwrap().path, 1);
        let mut dir = at(0, b"glenda");
        assert_eq!(walk(&mut fs, &mut dir, b"b").unwrap().path, 2);
        let mut dir = at(0, b"glenda");
        walk(&mut fs, &mut dir, b"a").unwrap();
        assert_eq!(walk(&mut fs, &mut dir, b"..").unwrap().path, 0);
        assert_eq!(walk(&mut fs, &mut dir, b".").unwrap().path, 0);
        let mut dir = at(0, b"glenda");
        assert_eq!(walk(&mut fs, &mut dir, b"c").unwrap().path, 3);
        assert_eq_missing(walk(&mut fs, &mut dir, b"no"));
    }

    fn assert_eq_missing(got: Result<Qid>) {
        assert_eq!(got.unwrap_err(), ENOEXIST);
    }

    #[test]
    fn names_reject_dot_dotdot_slash_and_nul() {
        let (mut fs, mut dir) = attached(b"glenda");
        for name in [b".".as_slice(), b"..", b"a/b", b"a\0b", b""] {
            assert_eq!(fs.create(&mut dir, name, 0o666, OREAD).unwrap_err(), ENAME, "{name:?}");
        }
        let long = vec![b'n'; PATHMAX + 1];
        assert_eq!(fs.create(&mut dir, &long, 0o666, OREAD).unwrap_err(), ENAME);
        let ok = vec![b'n'; PATHMAX];
        assert!(fs.create(&mut dir, &ok, 0o666, OREAD).is_ok());
    }

    #[test]
    fn directory_reads_are_stat_records_on_record_boundaries() {
        let (mut fs, _root) = attached(b"glenda");
        for name in [b"one".as_slice(), b"two", b"three"] {
            let _ = make_child(&mut fs, 0, name, 0o666, OREAD);
        }
        let all = fs.dir_bytes(0).unwrap();
        assert_eq!(all.len(), 3);
        let mut joined = Vec::new();
        for record in &all {
            assert!(r9_9p::stat_check(record));
            joined.extend_from_slice(record);
        }
        let mut got = vec![0u8; joined.len()];
        assert_eq!(fs.read_node(0, 0, &mut got).unwrap(), joined.len());
        assert_eq!(got, joined);
        let mut small = vec![0u8; all[0].len() + all[1].len() - 1];
        let n = fs.read_node(0, 0, &mut small).unwrap();
        assert_eq!(n, all[0].len());
        let mut rest = vec![0u8; joined.len() - n];
        assert_eq!(fs.read_node(0, n as i64, &mut rest).unwrap(), joined.len() - n);
        assert_eq!(&rest, &joined[n..]);
        assert_eq!(fs.read_node(0, 1, &mut rest).unwrap_err(), "bad offset");
        assert_eq!(fs.read_node(0, joined.len() as i64 + 1, &mut rest).unwrap(), 0);
    }

    #[test]
    fn wstat_renames_changes_mode_mtime_and_truncates() {
        let (mut fs, _root) = attached(b"glenda");
        let mut child = make_child(&mut fs, 0, b"old", 0o666, OREAD);
        fs.write(&mut child, 0, b"abcdef").unwrap();
        let untouched = || Stat {
            r#type: 0xffff,
            dev: u32::MAX,
            qid: Qid::new(0xff, u32::MAX, u64::MAX),
            mode: u32::MAX,
            atime: u32::MAX,
            mtime: u32::MAX,
            length: -1,
            ..Stat::default()
        };
        let mut w = untouched();
        w.name = b"new".to_vec();
        w.mode = 0o600;
        w.mtime = 1234;
        w.length = 2;
        fs.wstat(&mut child, &w).unwrap();
        let stat = fs.stat(&child).unwrap();
        assert_eq!(stat.name, b"new");
        assert_eq!(stat.mode, 0o600);
        assert_eq!(stat.mtime, 1234);
        assert_eq!(stat.length, 2);
        let mut buf = [0; 4];
        assert_eq!(fs.read(&mut child, 0, &mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], b"ab");
        let _ = make_child(&mut fs, 0, b"other", 0o666, OREAD);
        let mut clash = untouched();
        clash.name = b"other".to_vec();
        assert_eq!(fs.wstat(&mut child, &clash).unwrap_err(), EEXIST);
        clash.name = b"bad/name".to_vec();
        assert_eq!(fs.wstat(&mut child, &clash).unwrap_err(), ENAME);
    }

    #[test]
    fn remove_refuses_root_and_nonempty_directories() {
        let (mut fs, mut root) = attached(b"glenda");
        assert_eq!(fs.remove(&mut root).unwrap_err(), EPERM);
        let _d = make_child(&mut fs, 0, b"d", DMDIR | 0o777, OREAD);
        let inner = make_child(&mut fs, 1, b"inner", 0o666, OREAD);
        let mut d = at(1, b"glenda");
        assert_eq!(fs.remove(&mut d).unwrap_err(), ENOTEMPTY);
        let mut inner = inner;
        fs.remove(&mut inner).unwrap();
        let mut d = at(1, b"glenda");
        fs.remove(&mut d).unwrap();
        let mut root = at(0, b"glenda");
        assert_eq!(walk(&mut fs, &mut root, b"d").unwrap_err(), ENOEXIST);
    }

    #[test]
    fn permissions_are_owner_group_other() {
        let (mut fs, _root) = attached(b"glenda");
        let _ = make_child(&mut fs, 0, b"secret", 0o600, OREAD);
        let mut other = at(0, b"wanda");
        walk(&mut fs, &mut other, b"secret").unwrap();
        assert_eq!(fs.open(&mut other, OREAD).unwrap_err(), EPERM);
        let mut other = at(0, b"wanda");
        assert_eq!(fs.create(&mut other, b"nope", 0o666, OREAD).unwrap_err(), EPERM);
    }
}
