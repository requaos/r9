//! A read-only 9P handler over an in-memory tree: what every `tapefs`
//! archive format decodes to before it is served.

use std::collections::BTreeMap;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

use crate::tar::{Entry, Kind};

/// One node of an archive tree.
#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: String,
    pub mode: u32,
    pub mtime: u64,
    pub kind: Kind,
    pub data: Vec<u8>,
    pub children: BTreeMap<String, Node>,
}

impl Node {
    pub fn dir(name: &str) -> Node {
        Node { name: name.into(), mode: 0o755, kind: Kind::Dir, ..Node::default() }
    }

    pub fn file(name: &str, data: Vec<u8>, mode: u32, mtime: u64) -> Node {
        Node { name: name.into(), mode, mtime, kind: Kind::File, data, ..Node::default() }
    }

    fn child(&self, name: &str) -> Option<&Node> {
        self.children.get(name)
    }
}

/// A whole archive.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub root: Node,
    next_qid: u64,
    /// Every node's stable serial number, keyed by its path.
    pub qids: BTreeMap<String, u64>,
}

impl Tree {
    /// Build a tree from archive entries; paths are split on `/`.
    pub fn from_entries(entries: &[Entry]) -> Tree {
        let mut tree = Tree { root: Node::dir("/"), next_qid: 1, qids: BTreeMap::new() };
        for entry in entries {
            tree.insert(entry);
        }
        tree
    }

    fn insert(&mut self, entry: &Entry) {
        let path = entry.path.trim_start_matches('/').trim_end_matches('/');
        if path.is_empty() {
            return;
        }
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let mut node = &mut self.root;
        let mut so_far = String::new();
        let mut fresh = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            so_far.push('/');
            so_far.push_str(part);
            let is_last = i + 1 == parts.len();
            node = node.children.entry((*part).to_string()).or_insert_with(|| {
                let mut child = Node::dir(part);
                child.mode = 0o755;
                if is_last && entry.kind != Kind::Dir {
                    child.kind = entry.kind;
                    child.mode = entry.mode;
                    child.mtime = entry.mtime;
                    child.data = entry.data.clone();
                }
                child
            });
            if !self.qids.contains_key(&so_far) {
                fresh.push(so_far.clone());
            }
        }
        for key in fresh {
            let qid = self.next_qid;
            self.next_qid += 1;
            self.qids.insert(key, qid);
        }
        if entry.kind == Kind::Dir {
            node.kind = Kind::Dir;
        }
        node.mode = entry.mode;
        node.mtime = entry.mtime;
        if entry.kind == Kind::File {
            node.data = entry.data.clone();
        }
    }

    fn node_at(&self, path: &str) -> Option<&Node> {
        let mut node = &self.root;
        for part in path.split('/').filter(|part| !part.is_empty()) {
            node = node.child(part)?;
        }
        Some(node)
    }

    pub fn qid_for(&self, path: &str, _node: &Node) -> u64 {
        self.qids.get(path).copied().unwrap_or(1)
    }
}

/// The 9P handler over a [`Tree`].
pub struct TreeFs {
    pub tree: Tree,
    /// The archive's name, in errors.
    pub label: &'static str,
}

impl TreeFs {
    pub fn new(tree: Tree, label: &'static str) -> TreeFs {
        TreeFs { tree, label }
    }

    fn stat_for(&self, path: &str, node: &Node) -> Stat {
        let dir = node.kind == Kind::Dir;
        Stat {
            qid: Qid::new(
                if dir { Qid::QTDIR } else { Qid::QTFILE },
                node.mtime as u32,
                self.tree.qid_for(path, node),
            ),
            mode: if dir {
                node.mode | DMDIR
            } else {
                node.mode & 0o777
            },
            atime: node.mtime as u32,
            mtime: node.mtime as u32,
            length: if dir { 0 } else { node.data.len() as i64 },
            name: node.name.as_bytes().to_vec(),
            uid: b"archive".to_vec(),
            gid: b"archive".to_vec(),
            ..Stat::default()
        }
    }
}

impl Handler for TreeFs {
    type Aux = Vec<String>;

    fn name(&self) -> &str {
        self.label
    }

    fn attach(&mut self, fid: &mut Fid<Vec<String>>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
        let text = String::from_utf8_lossy(aname);
        let parts: Vec<String> =
            text.split('/').filter(|part| !part.is_empty() && *part != ".").map(str::to_string).collect();
        let path = parts.join("/");
        let node = self.tree.node_at(&path).ok_or_else(|| format!("{}: no such path", self.label))?;
        let qid = Qid::new(
            if node.kind == Kind::Dir { Qid::QTDIR } else { Qid::QTFILE },
            node.mtime as u32,
            self.tree.qid_for(&path, node),
        );
        fid.aux = Some(parts);
        Ok(qid)
    }

    fn clone(&mut self, from: &Fid<Vec<String>>, to: &mut Fid<Vec<String>>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Vec<String>>, name: &[u8]) -> Result<Qid> {
        let path = fid.aux.clone().unwrap_or_default().join("/");
        let node = self.tree.node_at(&path).ok_or("no such directory")?;
        if node.kind != Kind::Dir {
            return Err("walk in non-directory".into());
        }
        let name = String::from_utf8_lossy(name).into_owned();
        let child = node.children.get(&name).ok_or_else(|| format!("{}: no such file: {name}", self.label))?;
        let mut parts = fid.aux.clone().unwrap_or_default();
        parts.push(name);
        let child_path = parts.join("/");
        let qid = Qid::new(
            if child.kind == Kind::Dir { Qid::QTDIR } else { Qid::QTFILE },
            child.mtime as u32,
            self.tree.qid_for(&child_path, child),
        );
        fid.aux = Some(parts);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Vec<String>>, mode: u8) -> Result<(Qid, u32)> {
        if mode & 3 != 0 {
            return Err(format!("{}: read-only", self.label));
        }
        Ok((fid.qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<Vec<String>>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let path = fid.aux.clone().unwrap_or_default().join("/");
        let node = self.tree.node_at(&path).ok_or("no such file")?.clone();
        let bytes = if node.kind == Kind::Dir {
            let mut listing = Vec::new();
            for child in node.children.values() {
                let child_path = if path.is_empty() {
                    child.name.clone()
                } else {
                    format!("{path}/{}", child.name)
                };
                let stat = self.stat_for(&child_path, child);
                if let Some(encoded) = stat.to_vec() {
                    listing.extend_from_slice(&encoded);
                }
            }
            listing
        } else {
            node.data
        };
        let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        if offset >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - offset);
        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, _fid: &mut Fid<Vec<String>>, _offset: i64, _data: &[u8]) -> Result<u32> {
        Err(format!("{}: read-only", self.label))
    }

    fn stat(&mut self, fid: &Fid<Vec<String>>) -> Result<Stat> {
        let path = fid.aux.clone().unwrap_or_default().join("/");
        let node = self.tree.node_at(&path).ok_or("no such file")?;
        Ok(self.stat_for(&path, node))
    }
}
