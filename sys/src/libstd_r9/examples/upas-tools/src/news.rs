//! `upas/news` (NNTP client) and `upas/nntpfs` (a 9P2000 view of a news
//! spool).

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat};

/// One article in a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Article {
    /// The article number.
    pub number: u32,
    /// The `Message-ID`, without angle brackets.
    pub message_id: String,
    /// The raw article.
    pub raw: Vec<u8>,
}

/// A simple local news spool.
#[derive(Clone, Debug, Default)]
pub struct NewsSpool {
    /// Groups by name.
    pub groups: BTreeMap<String, Vec<Article>>,
}

impl NewsSpool {
    /// An empty spool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an article, numbering it within the group.
    pub fn add(&mut self, group: &str, message_id: &str, raw: Vec<u8>) -> u32 {
        let articles = self.groups.entry(group.to_owned()).or_default();
        let number = articles.last().map(|article| article.number + 1).unwrap_or(1);
        articles.push(Article { number, message_id: message_id.to_owned(), raw });
        number
    }

    /// Load an mbox-like spool file: one group per directory is the real
    /// layout; this port takes a `name: article` text file.
    pub fn parse(text: &str) -> Self {
        let mut spool = Self::new();
        for block in text.split("\n===\n") {
            let Some((header, body)) = block.split_once('\n') else {
                continue;
            };
            let mut fields = header.split_whitespace();
            let Some(group) = fields.next() else { continue };
            let message_id = fields.next().unwrap_or("unknown@r9");
            spool.add(group, message_id, body.as_bytes().to_vec());
        }
        spool
    }
}

/// A node in the news filesystem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewsNode {
    /// The filesystem root.
    Root,
    /// A group directory.
    Group(String),
    /// One article in a group.
    Article(String, usize),
    /// A group's control file.
    Ctl(String),
}

impl NewsNode {
    fn name(&self, spool: &NewsSpool) -> String {
        match self {
            Self::Root => String::from("/"),
            Self::Group(name) => name.clone(),
            Self::Article(group, index) => spool
                .groups
                .get(group)
                .and_then(|articles| articles.get(*index))
                .map(|article| article.number.to_string())
                .unwrap_or_default(),
            Self::Ctl(_) => String::from("ctl"),
        }
    }

    fn is_dir(&self) -> bool {
        matches!(self, Self::Root | Self::Group(_))
    }

    fn path(&self, spool: &NewsSpool) -> u64 {
        match self {
            Self::Root => 1,
            Self::Group(name) => 0x1000 | (hash(name) & 0x0fff),
            Self::Ctl(name) => 0x2000 | (hash(name) & 0x0fff),
            Self::Article(group, index) => {
                let number = spool
                    .groups
                    .get(group)
                    .and_then(|articles| articles.get(*index))
                    .map(|article| article.number)
                    .unwrap_or(*index as u32 + 1);
                0x1_0000 | ((hash(group) & 0xffff) << 16) | u64::from(number)
            }
        }
    }
}

fn hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// The `nntpfs` 9P server.
pub struct NewsFs {
    /// The spool.
    pub spool: NewsSpool,
}

impl NewsFs {
    /// A filesystem over a spool.
    pub fn new(spool: NewsSpool) -> Self {
        Self { spool }
    }

    /// A filesystem from spool text.
    pub fn parse(text: &str) -> Self {
        Self::new(NewsSpool::parse(text))
    }

    fn node(&self, fid: &Fid<NewsNode>) -> P9Result<NewsNode> {
        fid.aux.clone().ok_or_else(|| String::from("unknown fid"))
    }

    fn children(&self, node: &NewsNode) -> Vec<NewsNode> {
        match node {
            NewsNode::Root => {
                self.spool.groups.keys().map(|name| NewsNode::Group(name.clone())).collect()
            }
            NewsNode::Group(name) => {
                let mut out = Vec::new();
                if let Some(articles) = self.spool.groups.get(name) {
                    out.extend(
                        (0..articles.len()).map(|index| NewsNode::Article(name.clone(), index)),
                    );
                }
                out.push(NewsNode::Ctl(name.clone()));
                out
            }
            _ => Vec::new(),
        }
    }

    fn data(&self, node: &NewsNode) -> P9Result<Vec<u8>> {
        match node {
            NewsNode::Root | NewsNode::Group(_) => Ok(Vec::new()),
            NewsNode::Ctl(group) => {
                let articles = self.spool.groups.get(group).cloned().unwrap_or_default();
                let low = articles.first().map(|article| article.number).unwrap_or(0);
                let high = articles.last().map(|article| article.number).unwrap_or(0);
                Ok(format!("{group} {low} {high} {}\n", articles.len()).into_bytes())
            }
            NewsNode::Article(group, index) => self
                .spool
                .groups
                .get(group)
                .and_then(|articles| articles.get(*index))
                .map(|article| article.raw.clone())
                .ok_or_else(|| String::from("no such article")),
        }
    }

    fn qid(&self, node: &NewsNode) -> Qid {
        if node.is_dir() {
            Qid::new(Qid::QTDIR, 0, self.node_path(node))
        } else {
            Qid::new(Qid::QTFILE, 0, self.node_path(node))
        }
    }

    fn node_path(&self, node: &NewsNode) -> u64 {
        node.path(&self.spool)
    }

    fn stat_of(&self, node: &NewsNode) -> Stat {
        let dir = node.is_dir();
        Stat {
            qid: self.qid(node),
            mode: if dir { DMDIR | 0o555 } else { 0o444 },
            atime: 0,
            mtime: 0,
            length: if dir {
                0
            } else {
                self.data(node).map(|data| data.len()).unwrap_or(0) as i64
            },
            name: node.name(&self.spool).into_bytes(),
            uid: b"news".to_vec(),
            gid: b"news".to_vec(),
            muid: b"news".to_vec(),
            ..Stat::default()
        }
    }
}

impl Handler for NewsFs {
    type Aux = NewsNode;

    fn name(&self) -> &str {
        "nntpfs"
    }

    fn attach(&mut self, fid: &mut Fid<NewsNode>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(NewsNode::Root);
        Ok(self.qid(&NewsNode::Root))
    }

    fn clone(&mut self, from: &Fid<NewsNode>, to: &mut Fid<NewsNode>) -> P9Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<NewsNode>, name: &[u8]) -> P9Result<Qid> {
        let name = String::from_utf8_lossy(name).into_owned();
        let node = self.node(fid)?;
        if name == "." {
            return Ok(self.qid(&node));
        }
        if name == ".." {
            let parent = match &node {
                NewsNode::Root | NewsNode::Group(_) => NewsNode::Root,
                NewsNode::Article(group, _) | NewsNode::Ctl(group) => {
                    NewsNode::Group(group.clone())
                }
            };
            fid.aux = Some(parent.clone());
            return Ok(self.qid(&parent));
        }
        let next = match &node {
            NewsNode::Root => {
                if self.spool.groups.contains_key(&name) {
                    NewsNode::Group(name)
                } else {
                    return Err(format!("no such group: {name}"));
                }
            }
            NewsNode::Group(group) => {
                if name == "ctl" {
                    NewsNode::Ctl(group.clone())
                } else {
                    let number: u32 =
                        name.parse().map_err(|_| format!("no such article: {name}"))?;
                    let articles = self.spool.groups.get(group).cloned().unwrap_or_default();
                    let index = articles
                        .iter()
                        .position(|article| article.number == number)
                        .ok_or_else(|| format!("no such article: {number}"))?;
                    NewsNode::Article(group.clone(), index)
                }
            }
            _ => return Err(String::from("not a directory")),
        };
        fid.aux = Some(next.clone());
        Ok(self.qid(&next))
    }

    fn read(&mut self, fid: &mut Fid<NewsNode>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let node = self.node(fid)?;
        let data = if node.is_dir() {
            let mut all = Vec::new();
            for child in self.children(&node) {
                if let Some(record) = self.stat_of(&child).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            all
        } else {
            self.data(&node)?
        };
        let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
        if offset >= data.len() {
            return Ok(0);
        }
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    fn write(&mut self, _fid: &mut Fid<NewsNode>, _offset: i64, _data: &[u8]) -> P9Result<u32> {
        Err(String::from("read-only filesystem"))
    }

    fn stat(&mut self, fid: &Fid<NewsNode>) -> P9Result<Stat> {
        Ok(self.stat_of(&self.node(fid)?))
    }
}

/// An NNTP client failure.
#[derive(Debug)]
pub enum NntpError {
    /// The connection failed.
    Io(io::Error),
    /// The server refused the command.
    Refused(String),
    /// The wire did not have the protocol's shape.
    Protocol(String),
}

impl fmt::Display for NntpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "i/o: {error}"),
            Self::Refused(text) => write!(f, "refused: {text}"),
            Self::Protocol(text) => write!(f, "protocol: {text}"),
        }
    }
}

impl std::error::Error for NntpError {}

impl From<io::Error> for NntpError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// An NNTP client.
pub struct NntpClient<S: Read + Write> {
    stream: BufReader<S>,
}

impl<S: Read + Write> NntpClient<S> {
    /// A client over an open stream.
    pub fn new(stream: S) -> Self {
        Self { stream: BufReader::new(stream) }
    }

    fn line(&mut self) -> Result<String, NntpError> {
        let mut line = String::new();
        if self.stream.read_line(&mut line)? == 0 {
            return Err(NntpError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "server closed the connection",
            )));
        }
        Ok(line.trim_end_matches(['\r', '\n']).to_owned())
    }

    /// Send a command and return its status line.
    pub fn command(&mut self, line: &str) -> Result<String, NntpError> {
        if line.contains(['\r', '\n']) {
            return Err(NntpError::Protocol(String::from("newline in command")));
        }
        let stream = self.stream.get_mut();
        stream.write_all(line.as_bytes())?;
        stream.write_all(b"\r\n")?;
        stream.flush()?;
        self.line()
    }

    fn multiline(&mut self) -> Result<Vec<u8>, NntpError> {
        let mut out = Vec::new();
        loop {
            let line = self.line()?;
            if line == "." {
                return Ok(out);
            }
            let line = line.strip_prefix("..").map(|rest| format!(".{rest}")).unwrap_or(line);
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
    }

    /// Read the greeting.
    pub fn greet(&mut self) -> Result<String, NntpError> {
        let line = self.line()?;
        check_status(&line, '2')
    }

    /// `GROUP`: (count, low, high).
    pub fn group(&mut self, name: &str) -> Result<(u32, u32, u32), NntpError> {
        let line = self.command(&format!("GROUP {name}"))?;
        let text = check_status(&line, '2')?;
        let numbers: Vec<u32> =
            text.split_whitespace().take(3).filter_map(|word| word.parse().ok()).collect();
        if numbers.len() < 3 {
            return Err(NntpError::Protocol(format!("bad GROUP answer: {line}")));
        }
        Ok((numbers[0], numbers[1], numbers[2]))
    }

    /// `ARTICLE`.
    pub fn article(&mut self, message: &str) -> Result<Vec<u8>, NntpError> {
        let line = self.command(&format!("ARTICLE {message}"))?;
        check_status(&line, '2')?;
        self.multiline()
    }

    /// `HEAD`.
    pub fn head(&mut self, message: &str) -> Result<Vec<u8>, NntpError> {
        let line = self.command(&format!("HEAD {message}"))?;
        check_status(&line, '2')?;
        self.multiline()
    }

    /// `BODY`.
    pub fn body(&mut self, message: &str) -> Result<Vec<u8>, NntpError> {
        let line = self.command(&format!("BODY {message}"))?;
        check_status(&line, '2')?;
        self.multiline()
    }

    /// `LIST`: group names and descriptions.
    pub fn list(&mut self) -> Result<Vec<String>, NntpError> {
        let line = self.command("LIST")?;
        check_status(&line, '2')?;
        let raw = self.multiline()?;
        Ok(String::from_utf8_lossy(&raw)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// `POST`, with a message already carrying its headers.
    pub fn post(&mut self, message: &[u8]) -> Result<(), NntpError> {
        let line = self.command("POST")?;
        check_status(&line, '3')?;
        let stream = self.stream.get_mut();
        write_dot_stuffed(stream, message)?;
        stream.flush()?;
        let line = self.line()?;
        check_status(&line, '2')?;
        Ok(())
    }

    /// `QUIT`.
    pub fn quit(&mut self) -> Result<(), NntpError> {
        let line = self.command("QUIT")?;
        check_status(&line, '2')?;
        Ok(())
    }
}

fn check_status(line: &str, want: char) -> Result<String, NntpError> {
    let mut chars = line.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some(first), Some(_), Some(_)) if first == want => {
            Ok(line.get(4..).unwrap_or("").trim().to_owned())
        }
        _ => Err(NntpError::Refused(line.to_owned())),
    }
}

/// Dot-stuff an article and end it with the lone dot.
pub fn write_dot_stuffed<W: Write>(out: &mut W, message: &[u8]) -> io::Result<()> {
    if message.is_empty() {
        return out.write_all(b".\r\n");
    }
    let mut lines: Vec<&[u8]> = message.split(|&byte| byte == b'\n').collect();
    if message.ends_with(b"\n") {
        lines.pop();
    }
    for line in lines {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.first() == Some(&b'.') {
            out.write_all(b".")?;
        }
        out.write_all(line)?;
        out.write_all(b"\r\n")?;
    }
    out.write_all(b".\r\n")
}

/// Serve `nntpfs` over standard input and output.
pub fn serve_news_stdio(spool: NewsSpool) -> io::Result<()> {
    let mut fs = NewsFs::new(spool);
    let mut conn = upas::Stdio;
    r9_9p::serve(&mut conn, &mut fs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, NOFID, Server};

    fn spool() -> NewsSpool {
        let mut spool = NewsSpool::new();
        spool.add("comp.os.r9", "one@r9", b"From: a@b\r\nSubject: one\r\n\r\nfirst\r\n".to_vec());
        spool.add("comp.os.r9", "two@r9", b"From: c@d\r\nSubject: two\r\n\r\nsecond\r\n".to_vec());
        spool.add("comp.lang.rust", "three@r9", b"Subject: three\r\n\r\nthird\r\n".to_vec());
        spool
    }

    #[test]
    fn spool_numbers_and_parses_blocks() {
        let spool = spool();
        assert_eq!(spool.groups["comp.os.r9"].len(), 2);
        assert_eq!(spool.groups["comp.os.r9"][1].number, 2);
        let parsed =
            NewsSpool::parse("g1 id1\nSubject: x\n\nbody\n===\ng1 id2\nSubject: y\n\nbody\n");
        assert_eq!(parsed.groups["g1"].len(), 2);
    }

    #[test]
    fn fs_walks_reads_and_stats() {
        let mut fs = NewsFs::new(spool());
        let mut server = Server::<NewsFs>::new();
        let attach = Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: NOFID,
            uname: b"news".to_vec(),
            aname: Vec::new(),
        };
        assert!(matches!(server.handle(attach, &mut fs), Msg::Rattach { .. }));
        let walk = Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"comp.os.r9".to_vec()] };
        let reply = server.handle(walk, &mut fs);
        let Msg::Rwalk { wqid, .. } = reply else { panic!("walk") };
        assert_eq!(wqid.len(), 1);
        assert!(wqid[0].is_dir());
        let walk = Msg::Twalk { tag: 3, fid: 1, newfid: 2, wname: vec![b"2".to_vec()] };
        assert!(matches!(server.handle(walk, &mut fs), Msg::Rwalk { .. }));
        let open = Msg::Topen { tag: 4, fid: 2, mode: 0 };
        assert!(matches!(server.handle(open, &mut fs), Msg::Ropen { .. }));
        let read = Msg::Tread { tag: 5, fid: 2, offset: 0, count: 4096 };
        let Msg::Rread { data, .. } = server.handle(read, &mut fs) else { panic!("read") };
        assert!(String::from_utf8_lossy(&data).contains("second"));
        let stat = Msg::Tstat { tag: 6, fid: 1 };
        let Msg::Rstat { stat, .. } = server.handle(stat, &mut fs) else { panic!("stat") };
        let record = Stat::decode(&stat).unwrap().0;
        assert_eq!(record.name, b"comp.os.r9");
        let ctl = Msg::Twalk { tag: 7, fid: 1, newfid: 3, wname: vec![b"ctl".to_vec()] };
        assert!(matches!(server.handle(ctl, &mut fs), Msg::Rwalk { .. }));
        server.handle(Msg::Topen { tag: 8, fid: 3, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 9, fid: 3, offset: 0, count: 4096 }, &mut fs)
        else {
            panic!("ctl read")
        };
        assert!(String::from_utf8_lossy(&data).starts_with("comp.os.r9 1 2 2"));
        let bad = Msg::Twalk { tag: 10, fid: 1, newfid: 4, wname: vec![b"99".to_vec()] };
        assert!(matches!(server.handle(bad, &mut fs), Msg::Rerror { .. }));
        let up = Msg::Twalk { tag: 11, fid: 1, newfid: 5, wname: vec![b"..".to_vec()] };
        assert!(matches!(server.handle(up, &mut fs), Msg::Rwalk { .. }));
        let root_stat = server.handle(Msg::Tstat { tag: 12, fid: 5 }, &mut fs);
        let Msg::Rstat { stat, .. } = root_stat else { panic!("root stat") };
        assert_eq!(Stat::decode(&stat).unwrap().0.name, b"/");
    }

    #[test]
    fn client_talks_to_a_scripted_server() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut line = String::new();
            writer.write_all(b"200 r9 news ready\r\n").unwrap();
            while reader.read_line(&mut line).unwrap() > 0 {
                let command = line.trim().to_owned();
                match command.split_whitespace().next().unwrap_or("") {
                    "GROUP" => {
                        writer.write_all(b"211 2 1 2 comp.os.r9\r\n").unwrap();
                    }
                    "ARTICLE" => {
                        writer.write_all(b"220 2 <two@r9> article follows\r\nSubject: two\r\n\r\nsecond\r\n.\r\n").unwrap();
                    }
                    "LIST" => {
                        writer
                            .write_all(b"215 list follows\r\ncomp.os.r9 test group\r\n.\r\n")
                            .unwrap();
                    }
                    "POST" => {
                        writer.write_all(b"340 send it\r\n").unwrap();
                        loop {
                            let mut posted = String::new();
                            reader.read_line(&mut posted).unwrap();
                            if posted.trim_end() == "." {
                                break;
                            }
                        }
                        writer.write_all(b"240 posted\r\n").unwrap();
                    }
                    "QUIT" => {
                        writer.write_all(b"205 bye\r\n").unwrap();
                        break;
                    }
                    _ => writer.write_all(b"500 unknown\r\n").unwrap(),
                }
                writer.flush().unwrap();
                line.clear();
            }
        });
        let stream = TcpStream::connect(address).unwrap();
        let mut client = NntpClient::new(stream);
        assert!(client.greet().unwrap().contains("ready"));
        assert_eq!(client.group("comp.os.r9").unwrap(), (2, 1, 2));
        let article = client.article("2").unwrap();
        assert!(String::from_utf8_lossy(&article).contains("second"));
        assert_eq!(client.list().unwrap().len(), 1);
        client.post(b"Subject: post\r\n\r\nbody\r\n").unwrap();
        client.quit().unwrap();
        handle.join().unwrap();
    }
}
