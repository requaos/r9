//! `aux/consolefs`: a 9P multiplexer over named serial consoles.
//!
//! Each console has three files: `in` (write bytes to the console), `out`
//! (read what the console produced) and `ctl` (`reset`, `echo text`).  The
//! root's `ctl` creates and removes consoles.  The transport is a buffer,
//! so tests need no serial port.

use std::collections::BTreeMap;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat};

/// One console's buffers.
#[derive(Clone, Debug, Default)]
pub struct Console {
    /// Bytes written by the client.
    pub input: Vec<u8>,
    /// Bytes produced by the console.
    pub output: Vec<u8>,
}

impl Console {
    fn ctl(&mut self, data: &[u8]) -> P9Result<()> {
        let text = String::from_utf8_lossy(data);
        for line in text.lines() {
            if line.trim() == "reset" {
                self.input.clear();
                self.output.clear();
            } else if let Some(echo) = line.strip_prefix("echo ") {
                self.output.extend_from_slice(echo.as_bytes());
            } else if !line.trim().is_empty() {
                return Err(String::from("usage: reset | echo text"));
            }
        }
        Ok(())
    }
}

/// A node in the console filesystem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    /// The root.
    Root,
    /// The root control file.
    RootCtl,
    /// A console directory.
    Console(String),
    /// A console's input.
    In(String),
    /// A console's output.
    Out(String),
    /// A console's control.
    Ctl(String),
}

impl Node {
    fn name(&self) -> String {
        match self {
            Self::Root => String::from("/"),
            Self::RootCtl => String::from("ctl"),
            Self::Console(name) => name.clone(),
            Self::In(_) => String::from("in"),
            Self::Out(_) => String::from("out"),
            Self::Ctl(_) => String::from("ctl"),
        }
    }

    fn is_dir(&self) -> bool {
        matches!(self, Self::Root | Self::Console(_))
    }

    fn path(&self) -> u64 {
        match self {
            Self::Root => 1,
            Self::RootCtl => 2,
            Self::Console(name) => 0x1000 | hash(name),
            Self::In(name) => 0x2000 | hash(name),
            Self::Out(name) => 0x3000 | hash(name),
            Self::Ctl(name) => 0x4000 | hash(name),
        }
    }
}

fn hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash & 0x0fff
}

/// The console filesystem.
#[derive(Clone, Debug, Default)]
pub struct ConsoleFs {
    consoles: BTreeMap<String, Console>,
}

impl ConsoleFs {
    /// An empty filesystem.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a console.
    pub fn add(&mut self, name: impl Into<String>) {
        self.consoles.entry(name.into()).or_default();
    }

    /// The consoles.
    pub fn consoles(&self) -> &BTreeMap<String, Console> {
        &self.consoles
    }

    fn node(&self, fid: &Fid<Node>) -> P9Result<Node> {
        fid.aux.clone().ok_or_else(|| String::from("unknown fid"))
    }

    fn qid(&self, node: &Node) -> Qid {
        if node.is_dir() {
            Qid::new(Qid::QTDIR, 0, node.path())
        } else {
            Qid::new(Qid::QTFILE, 0, node.path())
        }
    }

    fn data(&self, node: &Node) -> Vec<u8> {
        match node {
            Node::In(_) | Node::Ctl(_) => Vec::new(),
            Node::Out(name) => {
                self.consoles.get(name).map(|console| console.output.clone()).unwrap_or_default()
            }
            Node::RootCtl => {
                let mut out = String::new();
                for name in self.consoles.keys() {
                    out.push_str(name);
                    out.push('\n');
                }
                out.into_bytes()
            }
            _ => Vec::new(),
        }
    }

    fn stat_of(&self, node: &Node) -> Stat {
        Stat {
            qid: self.qid(node),
            mode: if node.is_dir() { DMDIR | 0o555 } else { 0o666 },
            length: self.data(node).len() as i64,
            name: node.name().into_bytes(),
            uid: b"console".to_vec(),
            gid: b"console".to_vec(),
            muid: b"console".to_vec(),
            ..Stat::default()
        }
    }

    fn root_ctl(&mut self, data: &[u8]) -> P9Result<()> {
        for line in String::from_utf8_lossy(data).lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["new", name] => {
                    self.add(*name);
                }
                ["remove", name] => {
                    if self.consoles.remove(*name).is_none() {
                        return Err(format!("no such console: {name}"));
                    }
                }
                [] => {}
                _ => return Err(String::from("usage: new name | remove name")),
            }
        }
        Ok(())
    }
}

impl Handler for ConsoleFs {
    type Aux = Node;

    fn name(&self) -> &str {
        "consolefs"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(Node::Root);
        Ok(self.qid(&Node::Root))
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> P9Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> P9Result<Qid> {
        let name = String::from_utf8_lossy(name).into_owned();
        let node = self.node(fid)?;
        if name == ".." {
            let up = match node {
                Node::Console(_) | Node::RootCtl => Node::Root,
                Node::In(console) | Node::Out(console) | Node::Ctl(console) => {
                    Node::Console(console)
                }
                Node::Root => Node::Root,
            };
            fid.aux = Some(up.clone());
            return Ok(self.qid(&up));
        }
        let next = match &node {
            Node::Root => {
                if name == "ctl" {
                    Node::RootCtl
                } else if self.consoles.contains_key(&name) {
                    Node::Console(name)
                } else {
                    return Err(format!("no such console: {name}"));
                }
            }
            Node::Console(console) => match name.as_str() {
                "in" => Node::In(console.clone()),
                "out" => Node::Out(console.clone()),
                "ctl" => Node::Ctl(console.clone()),
                _ => return Err(String::from("no such file")),
            },
            _ => return Err(String::from("not a directory")),
        };
        fid.aux = Some(next.clone());
        Ok(self.qid(&next))
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let node = self.node(fid)?;
        let data = if node.is_dir() {
            let mut all = Vec::new();
            let children: Vec<Node> = match &node {
                Node::Root => {
                    let mut out = vec![Node::RootCtl];
                    out.extend(self.consoles.keys().map(|name| Node::Console(name.clone())));
                    out
                }
                Node::Console(name) => {
                    vec![Node::In(name.clone()), Node::Out(name.clone()), Node::Ctl(name.clone())]
                }
                _ => Vec::new(),
            };
            for child in children {
                if let Some(record) = self.stat_of(&child).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            all
        } else {
            self.data(&node)
        };
        let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
        if offset >= data.len() {
            return Ok(0);
        }
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    fn write(&mut self, fid: &mut Fid<Node>, _offset: i64, data: &[u8]) -> P9Result<u32> {
        let node = self.node(fid)?;
        match node {
            Node::RootCtl => self.root_ctl(data)?,
            Node::In(name) => {
                let console =
                    self.consoles.get_mut(&name).ok_or_else(|| String::from("console gone"))?;
                console.input.extend_from_slice(data);
                console.output.extend_from_slice(data);
            }
            Node::Ctl(name) => {
                let console =
                    self.consoles.get_mut(&name).ok_or_else(|| String::from("console gone"))?;
                console.ctl(data)?;
            }
            _ => return Err(String::from("permission denied")),
        }
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Node>) -> P9Result<Stat> {
        Ok(self.stat_of(&self.node(fid)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, NOFID, Server};

    fn walk(server: &mut Server<ConsoleFs>, fs: &mut ConsoleFs, from: u32, to: u32, name: &[u8]) {
        let walk = Msg::Twalk { tag: 2, fid: from, newfid: to, wname: vec![name.to_vec()] };
        assert!(matches!(server.handle(walk, fs), Msg::Rwalk { .. }));
    }

    #[test]
    fn consoles_are_created_and_multiplexed() {
        let mut fs = ConsoleFs::new();
        fs.add("console0");
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        walk(&mut server, &mut fs, 0, 1, b"console0");
        walk(&mut server, &mut fs, 0, 2, b"console0");
        walk(&mut server, &mut fs, 2, 3, b"in");
        walk(&mut server, &mut fs, 0, 4, b"console0");
        walk(&mut server, &mut fs, 4, 5, b"out");
        server.handle(Msg::Topen { tag: 10, fid: 3, mode: 1 }, &mut fs);
        server.handle(Msg::Topen { tag: 11, fid: 5, mode: 0 }, &mut fs);
        let write = Msg::Twrite { tag: 12, fid: 3, offset: 0, data: b"hello".to_vec() };
        assert!(matches!(server.handle(write, &mut fs), Msg::Rwrite { count: 5, .. }));
        let read = Msg::Tread { tag: 13, fid: 5, offset: 0, count: 100 };
        let Msg::Rread { data, .. } = server.handle(read, &mut fs) else { panic!() };
        assert_eq!(data, b"hello");
        assert_eq!(fs.consoles()["console0"].input, b"hello");
    }

    #[test]
    fn root_ctl_adds_and_removes_consoles() {
        let mut fs = ConsoleFs::new();
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        walk(&mut server, &mut fs, 0, 1, b"ctl");
        server.handle(Msg::Topen { tag: 2, fid: 1, mode: 1 }, &mut fs);
        server.handle(
            Msg::Twrite { tag: 3, fid: 1, offset: 0, data: b"new ttyS0\nnew ttyS1\n".to_vec() },
            &mut fs,
        );
        assert_eq!(fs.consoles().len(), 2);
        server.handle(
            Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"remove ttyS0\n".to_vec() },
            &mut fs,
        );
        assert!(fs.consoles().contains_key("ttyS1"));
        assert!(!fs.consoles().contains_key("ttyS0"));
        let bad = Msg::Twrite { tag: 5, fid: 1, offset: 0, data: b"remove nope\n".to_vec() };
        assert!(matches!(server.handle(bad, &mut fs), Msg::Rerror { .. }));
    }

    #[test]
    fn console_ctl_resets_and_echoes() {
        let mut fs = ConsoleFs::new();
        fs.add("c");
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        walk(&mut server, &mut fs, 0, 1, b"c");
        walk(&mut server, &mut fs, 1, 2, b"ctl");
        server.handle(Msg::Topen { tag: 2, fid: 2, mode: 1 }, &mut fs);
        server.handle(
            Msg::Twrite { tag: 3, fid: 2, offset: 0, data: b"echo one\n".to_vec() },
            &mut fs,
        );
        assert_eq!(fs.consoles()["c"].output, b"one");
        server
            .handle(Msg::Twrite { tag: 4, fid: 2, offset: 0, data: b"reset\n".to_vec() }, &mut fs);
        assert!(fs.consoles()["c"].output.is_empty());
    }
}
