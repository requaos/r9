//! A small, honest plumber provider.
//!
//! The mounted tree has `plumb/rules`, `plumb/send` and `plumb/inbox`.
//! Writes to `send` are queued in the running server and can be read from
//! `inbox`; no automatic application dispatch is claimed. `rules` is a
//! writable rule document for clients, with its initial text documenting
//! the spool-only behavior.

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat};

const MAX_RULES: usize = 64 * 1024;
const MAX_INBOX: usize = 1024 * 1024;
const DEFAULT_RULES: &str =
    "# r9 plumber: send spools messages to inbox; automatic dispatch is not installed.\n";

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Node {
    Root,
    Plumb,
    Rules,
    Send,
    Inbox,
}

impl Node {
    fn path(self) -> u64 {
        match self {
            Node::Root => 1,
            Node::Plumb => 2,
            Node::Rules => 3,
            Node::Send => 4,
            Node::Inbox => 5,
        }
    }

    fn directory(self) -> bool {
        matches!(self, Node::Root | Node::Plumb)
    }

    fn name(self) -> &'static [u8] {
        match self {
            Node::Root => b"/",
            Node::Plumb => b"plumb",
            Node::Rules => b"rules",
            Node::Send => b"send",
            Node::Inbox => b"inbox",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlumberFs {
    rules: Vec<u8>,
    inbox: Vec<u8>,
}

impl Default for PlumberFs {
    fn default() -> Self {
        Self { rules: DEFAULT_RULES.as_bytes().to_vec(), inbox: Vec::new() }
    }
}

impl PlumberFs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn rules(&self) -> &[u8] {
        &self.rules
    }

    pub fn inbox(&self) -> &[u8] {
        &self.inbox
    }

    fn node(fid: &Fid<Node>) -> P9Result<Node> {
        fid.aux.ok_or_else(|| "unknown fid".into())
    }

    fn qid(node: Node) -> Qid {
        Qid::new(if node.directory() { Qid::QTDIR } else { Qid::QTFILE }, 0, node.path())
    }

    fn data(&self, node: Node) -> Vec<u8> {
        match node {
            Node::Root | Node::Plumb => [Node::Plumb, Node::Rules, Node::Send, Node::Inbox]
                .into_iter()
                .filter(|child| match node {
                    Node::Root => *child == Node::Plumb,
                    Node::Plumb => *child != Node::Plumb,
                    _ => false,
                })
                .flat_map(|child| self.stat_of(child).to_vec().unwrap_or_default())
                .collect(),
            Node::Rules => self.rules.clone(),
            Node::Inbox => self.inbox.clone(),
            Node::Send => Vec::new(),
        }
    }

    fn stat_of(&self, node: Node) -> Stat {
        let length = match node {
            Node::Rules => self.rules.len(),
            Node::Inbox => self.inbox.len(),
            _ => 0,
        };
        Stat {
            qid: Self::qid(node),
            mode: if node.directory() { DMDIR | 0o755 } else { 0o666 },
            length: length as i64,
            name: node.name().to_vec(),
            uid: b"plumber".to_vec(),
            gid: b"plumber".to_vec(),
            muid: b"plumber".to_vec(),
            ..Stat::default()
        }
    }
}

impl Handler for PlumberFs {
    type Aux = Node;

    fn name(&self) -> &str {
        "plumber"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(Node::Root);
        Ok(Self::qid(Node::Root))
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> P9Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> P9Result<Qid> {
        let node = Self::node(fid)?;
        let next = match (node, name) {
            (Node::Root, b"plumb") => Node::Plumb,
            (Node::Plumb, b"rules") => Node::Rules,
            (Node::Plumb, b"send") => Node::Send,
            (Node::Plumb, b"inbox") => Node::Inbox,
            (Node::Root, b"..") => Node::Root,
            (Node::Plumb, b"..") => Node::Root,
            (_, b"..") => Node::Plumb,
            _ => return Err("plumber: file does not exist".into()),
        };
        fid.aux = Some(next);
        Ok(Self::qid(next))
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let data = self.data(Self::node(fid)?);
        let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        if offset >= data.len() {
            return Ok(0);
        }
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    fn write(&mut self, fid: &mut Fid<Node>, offset: i64, data: &[u8]) -> P9Result<u32> {
        match Self::node(fid)? {
            Node::Rules => {
                if offset != 0 {
                    return Err("plumber: rules must be replaced at offset zero".into());
                }
                if data.len() > MAX_RULES || std::str::from_utf8(data).is_err() {
                    return Err("plumber: rules must be UTF-8 no larger than 64 KiB".into());
                }
                self.rules.clear();
                self.rules.extend_from_slice(data);
            }
            Node::Send => {
                if data.is_empty() {
                    return Ok(0);
                }
                if std::str::from_utf8(data).is_err() {
                    return Err("plumber: messages must be UTF-8".into());
                }
                let needed = data.len() + usize::from(!data.ends_with(b"\n"));
                if self.inbox.len().saturating_add(needed) > MAX_INBOX {
                    return Err("plumber: inbox full; message not queued".into());
                }
                self.inbox.extend_from_slice(data);
                if !data.ends_with(b"\n") {
                    self.inbox.push(b'\n');
                }
            }
            _ => return Err("plumber: permission denied".into()),
        }
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Node>) -> P9Result<Stat> {
        Ok(self.stat_of(Self::node(fid)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, NOFID, Server};

    fn walk(server: &mut Server<PlumberFs>, fs: &mut PlumberFs, from: u32, to: u32, name: &[u8]) {
        let message = Msg::Twalk { tag: 2, fid: from, newfid: to, wname: vec![name.to_vec()] };
        assert!(matches!(server.handle(message, fs), Msg::Rwalk { .. }));
    }

    #[test]
    fn send_is_a_real_spool_and_rules_are_persistent() {
        let mut fs = PlumberFs::new();
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        walk(&mut server, &mut fs, 0, 1, b"plumb");
        walk(&mut server, &mut fs, 1, 2, b"send");
        walk(&mut server, &mut fs, 1, 3, b"inbox");
        walk(&mut server, &mut fs, 1, 4, b"rules");
        server.handle(Msg::Topen { tag: 3, fid: 2, mode: 1 }, &mut fs);
        server.handle(Msg::Topen { tag: 4, fid: 3, mode: 0 }, &mut fs);
        server.handle(Msg::Topen { tag: 5, fid: 4, mode: 2 }, &mut fs);
        let sent = Msg::Twrite { tag: 6, fid: 2, offset: 0, data: b"open /tmp/note".to_vec() };
        assert!(matches!(server.handle(sent, &mut fs), Msg::Rwrite { count: 14, .. }));
        let read = Msg::Tread { tag: 7, fid: 3, offset: 0, count: 100 };
        let Msg::Rread { data, .. } = server.handle(read, &mut fs) else { panic!() };
        assert_eq!(data, b"open /tmp/note\n");
        let rules = Msg::Twrite { tag: 8, fid: 4, offset: 0, data: b"# local rules\n".to_vec() };
        assert!(matches!(server.handle(rules, &mut fs), Msg::Rwrite { .. }));
        assert_eq!(fs.rules(), b"# local rules\n");
    }

    #[test]
    fn malformed_messages_and_nonzero_rule_offsets_are_refused() {
        let mut fs = PlumberFs::new();
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        walk(&mut server, &mut fs, 0, 1, b"plumb");
        walk(&mut server, &mut fs, 1, 2, b"send");
        walk(&mut server, &mut fs, 1, 3, b"rules");
        server.handle(Msg::Topen { tag: 2, fid: 2, mode: 1 }, &mut fs);
        server.handle(Msg::Topen { tag: 3, fid: 3, mode: 1 }, &mut fs);
        let bad = Msg::Twrite { tag: 4, fid: 2, offset: 0, data: vec![0xff] };
        assert!(matches!(server.handle(bad, &mut fs), Msg::Rerror { .. }));
        let bad = Msg::Twrite { tag: 5, fid: 3, offset: 1, data: b"x".to_vec() };
        assert!(matches!(server.handle(bad, &mut fs), Msg::Rerror { .. }));
        assert!(fs.inbox().is_empty());
    }
}
