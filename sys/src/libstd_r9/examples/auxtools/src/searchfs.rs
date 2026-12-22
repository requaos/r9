//! `aux/searchfs`: a 9P filesystem over an in-memory text index.
//!
//! Writing a query to `search` runs an AND over the inverted index;
//! reading `search` returns the matching document names, `stats` reports
//! counters, and each document is a file in the root.

use std::collections::{BTreeMap, BTreeSet};

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat, VolatilityClass};

/// One indexed document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// The file name.
    pub name: String,
    /// The text.
    pub text: String,
}

/// One search result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The document.
    pub document: String,
    /// How many query terms it contains.
    pub score: usize,
}

/// The search filesystem.
#[derive(Clone, Debug, Default)]
pub struct SearchFs {
    documents: Vec<Document>,
    index: BTreeMap<String, BTreeSet<usize>>,
    results: Vec<Hit>,
    searches: u64,
}

impl SearchFs {
    /// An empty filesystem.
    pub fn new() -> Self {
        Self::default()
    }

    /// Index a document.
    pub fn add(&mut self, name: impl Into<String>, text: impl Into<String>) {
        let name = name.into();
        let text = text.into();
        let position = self.documents.len();
        for token in tokens(&text) {
            self.index.entry(token).or_default().insert(position);
        }
        self.documents.push(Document { name, text });
    }

    /// The documents.
    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    /// The last results.
    pub fn results(&self) -> &[Hit] {
        &self.results
    }

    /// Run a query: every term must appear, scored by term repetitions.
    pub fn search(&mut self, query: &str) -> Vec<Hit> {
        self.searches += 1;
        let terms: Vec<String> = tokens(query);
        if terms.is_empty() {
            self.results.clear();
            return Vec::new();
        }
        let mut candidates: Option<BTreeSet<usize>> = None;
        for term in &terms {
            let matches = self.index.get(term).cloned().unwrap_or_default();
            candidates = Some(match candidates {
                None => matches,
                Some(current) => current.intersection(&matches).copied().collect(),
            });
        }
        let mut hits: Vec<Hit> = candidates
            .unwrap_or_default()
            .into_iter()
            .map(|position| {
                let document = &self.documents[position];
                let haystack = document.text.to_ascii_lowercase();
                let score = terms.iter().map(|term| haystack.matches(term.as_str()).count()).sum();
                Hit { document: document.name.clone(), score }
            })
            .collect();
        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.document.cmp(&b.document)));
        self.results = hits.clone();
        hits
    }

    fn doc_index(&self, name: &str) -> Option<usize> {
        self.documents.iter().position(|document| document.name == name)
    }

    fn stat_of(&self, node: &Node) -> Stat {
        let dir = node.is_dir();
        Stat {
            qid: self.qid(node),
            mode: if dir { DMDIR | 0o555 } else { 0o444 },
            length: if dir { 0 } else { self.data(node).len() as i64 },
            name: node.name(self).into_bytes(),
            uid: b"search".to_vec(),
            gid: b"search".to_vec(),
            muid: b"search".to_vec(),
            ..Stat::default()
        }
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
            Node::Search => self
                .results
                .iter()
                .map(|hit| format!("{}\t{}\n", hit.score, hit.document))
                .collect::<String>()
                .into_bytes(),
            Node::Stats => format!(
                "documents {} terms {} searches {}\n",
                self.documents.len(),
                self.index.len(),
                self.searches
            )
            .into_bytes(),
            Node::Doc(index) => self
                .documents
                .get(*index)
                .map(|document| document.text.clone().into_bytes())
                .unwrap_or_default(),
            Node::Root => Vec::new(),
        }
    }

    fn children(&self, node: &Node) -> Vec<Node> {
        match node {
            Node::Root => {
                let mut out = vec![Node::Search, Node::Stats];
                out.extend((0..self.documents.len()).map(Node::Doc));
                out
            }
            _ => Vec::new(),
        }
    }
}

/// A searchfs node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    /// The root.
    Root,
    /// The query/results file.
    Search,
    /// The counters.
    Stats,
    /// A document.
    Doc(usize),
}

impl Node {
    fn name(&self, fs: &SearchFs) -> String {
        match self {
            Self::Root => String::from("/"),
            Self::Search => String::from("search"),
            Self::Stats => String::from("stats"),
            Self::Doc(index) => {
                fs.documents.get(*index).map(|document| document.name.clone()).unwrap_or_default()
            }
        }
    }

    fn is_dir(&self) -> bool {
        *self == Self::Root
    }

    fn path(&self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Search => 2,
            Self::Stats => 3,
            Self::Doc(index) => 0x1000 + *index as u64,
        }
    }
}

impl Handler for SearchFs {
    type Aux = Node;

    fn name(&self) -> &str {
        "searchfs"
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
        let node = fid.aux.clone().ok_or_else(|| String::from("unknown fid"))?;
        if name == ".." {
            fid.aux = Some(Node::Root);
            return Ok(self.qid(&Node::Root));
        }
        if node != Node::Root {
            return Err(String::from("not a directory"));
        }
        let next = match name.as_str() {
            "search" => Node::Search,
            "stats" => Node::Stats,
            _ => {
                Node::Doc(self.doc_index(&name).ok_or_else(|| format!("no such document: {name}"))?)
            }
        };
        fid.aux = Some(next.clone());
        Ok(self.qid(&next))
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let node = fid.aux.clone().ok_or_else(|| String::from("unknown fid"))?;
        let data = if node.is_dir() {
            let mut all = Vec::new();
            for child in self.children(&node) {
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
        let node = fid.aux.clone().ok_or_else(|| String::from("unknown fid"))?;
        if node != Node::Search {
            return Err(String::from("permission denied"));
        }
        let query = String::from_utf8_lossy(data).trim().to_owned();
        if !query.is_empty() {
            self.search(&query);
        }
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Node>) -> P9Result<Stat> {
        let node = fid.aux.clone().ok_or_else(|| String::from("unknown fid"))?;
        Ok(self.stat_of(&node))
    }

    fn volatility(&self, fid: &Fid<Node>) -> VolatilityClass {
        match fid.aux {
            Some(Node::Search) | Some(Node::Doc(_)) => VolatilityClass::Leased,
            _ => VolatilityClass::Volatile,
        }
    }
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, NOFID, Server};

    fn fs() -> SearchFs {
        let mut fs = SearchFs::new();
        fs.add("one.txt", "the quick brown fox");
        fs.add("two.txt", "the lazy dog sleeps");
        fs.add("three.txt", "quick dog");
        fs
    }

    #[test]
    fn query_is_an_and_over_the_index() {
        let mut fs = fs();
        let hits = fs.search("quick dog");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].document, "three.txt");
        assert_eq!(hits[0].score, 2);
        assert!(fs.search("elephant").is_empty());
        let hits = fs.search("the");
        assert_eq!(hits.len(), 2);
    }

    fn walk(server: &mut Server<SearchFs>, fs: &mut SearchFs, from: u32, to: u32, name: &[u8]) {
        let walk = Msg::Twalk { tag: 2, fid: from, newfid: to, wname: vec![name.to_vec()] };
        assert!(matches!(server.handle(walk, fs), Msg::Rwalk { .. }));
    }

    fn compound_result(
        server: &mut Server<SearchFs>,
        fs: &mut SearchFs,
        tag: u16,
        ops: &[Msg],
    ) -> (u16, u16, Vec<Msg>) {
        let mut op_stream = Vec::new();
        for op in ops {
            op_stream.extend_from_slice(&op.to_vec().unwrap());
        }
        let (reply, _) = server.handle_extended(
            Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream },
            fs,
        );
        let Msg::Rcompound { num_completed, status, result_stream, .. } = reply else {
            panic!("expected Rcompound, got {reply:?}");
        };
        let mut results = Vec::new();
        let mut rest = result_stream.as_slice();
        while !rest.is_empty() {
            let (message, took) = Msg::decode(rest).unwrap();
            results.push(message);
            rest = &rest[took..];
        }
        (num_completed, status, results)
    }

    #[test]
    fn writing_search_runs_and_reading_returns_hits() {
        let mut fs = fs();
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        walk(&mut server, &mut fs, 0, 1, b"search");
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 2 }, &mut fs);
        let write = Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"quick\n".to_vec() };
        assert!(matches!(server.handle(write, &mut fs), Msg::Rwrite { .. }));
        let read = Msg::Tread { tag: 5, fid: 1, offset: 0, count: 4096 };
        let Msg::Rread { data, .. } = server.handle(read, &mut fs) else { panic!() };
        let text = String::from_utf8(data).unwrap();
        assert!(text.contains("one.txt"));
        assert!(text.contains("three.txt"));
        assert_eq!(fs.searches, 1);
    }

    #[test]
    fn documents_and_stats_read() {
        let mut fs = fs();
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        walk(&mut server, &mut fs, 0, 1, b"one.txt");
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 4, fid: 1, offset: 0, count: 4096 }, &mut fs)
        else {
            panic!()
        };
        assert_eq!(data, b"the quick brown fox");
        walk(&mut server, &mut fs, 0, 2, b"stats");
        server.handle(Msg::Topen { tag: 5, fid: 2, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 6, fid: 2, offset: 0, count: 4096 }, &mut fs)
        else {
            panic!()
        };
        assert!(String::from_utf8_lossy(&data).starts_with("documents 3 terms "));
        let bad = Msg::Twalk { tag: 7, fid: 0, newfid: 3, wname: vec![b"nope".to_vec()] };
        assert!(matches!(server.handle(bad, &mut fs), Msg::Rerror { .. }));
    }

    #[test]
    fn extended_compound_and_leased_volatility() {
        use r9_9p::{FID_CURRENT, NOFID, NOTAG, OREAD, OWRITE, VERSION_EXTENDED};
        let mut fs = fs();
        let mut server = Server::new();
        let version = Msg::Tversion {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
        };
        let (reply, _) = server.handle_extended(version, &mut fs);
        assert!(
            matches!(reply, Msg::Rversion { version, .. } if version == VERSION_EXTENDED)
        );
        let attach = Msg::Tattach {
            tag: 1,
            fid: 0,
            afid: NOFID,
            uname: b"u".to_vec(),
            aname: Vec::new(),
        };
        let (reply, exts) = server.handle_extended(attach, &mut fs);
        assert!(matches!(reply, Msg::Rattach { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

        let walk = Msg::Twalk {
            tag: 2,
            fid: 0,
            newfid: 1,
            wname: vec![b"search".to_vec()],
        };
        let (reply, exts) = server.handle_extended(walk, &mut fs);
        assert!(matches!(reply, Msg::Rwalk { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Leased));
        let (reply, exts) =
            server.handle_extended(Msg::Topen { tag: 3, fid: 1, mode: OWRITE }, &mut fs);
        assert!(matches!(reply, Msg::Ropen { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Leased));
        let write = Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"quick\n".to_vec() };
        let (reply, _) = server.handle_extended(write, &mut fs);
        assert!(matches!(reply, Msg::Rwrite { .. }));
        let revokes = server.drain_callbacks(&mut fs);
        assert!(matches!(&revokes[..], [Msg::TleaseRevoke { qid_path: 2, .. }]));

        let walk = Msg::Twalk {
            tag: 5,
            fid: 0,
            newfid: 2,
            wname: vec![b"stats".to_vec()],
        };
        let (reply, exts) = server.handle_extended(walk, &mut fs);
        assert!(matches!(reply, Msg::Rwalk { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Volatile));

        let walk = Msg::Twalk {
            tag: 6,
            fid: 0,
            newfid: 3,
            wname: vec![b"one.txt".to_vec()],
        };
        let (reply, exts) = server.handle_extended(walk, &mut fs);
        assert!(matches!(reply, Msg::Rwalk { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Leased));

        let ops = [
            Msg::Twalk {
                tag: 20,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"one.txt".to_vec()],
            },
            Msg::Tstat { tag: 21, fid: FID_CURRENT },
            Msg::Tclunk { tag: 22, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound_result(&mut server, &mut fs, 23, &ops);
        assert_eq!((completed, status), (3, r9_9p::COMPOUND_OK));
        assert!(matches!(results[0], Msg::Rwalk { .. }));
        assert!(matches!(results[1], Msg::Rstat { .. }));
        assert!(matches!(results[2], Msg::Rclunk { .. }));

        let ops = [
            Msg::Twalk {
                tag: 30,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"one.txt".to_vec()],
            },
            Msg::Topen { tag: 31, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 32, fid: FID_CURRENT, offset: 0, count: 4096 },
            Msg::Tclunk { tag: 33, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound_result(&mut server, &mut fs, 34, &ops);
        assert_eq!((completed, status), (4, r9_9p::COMPOUND_OK));
        assert!(matches!(
            &results[2],
            Msg::Rread { data, .. } if data == b"the quick brown fox"
        ));
    }
}
