//! `aux/disksim`: a 9P RAM disk that accounts for reads, writes and
//! configured per-operation latency.

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat, VolatilityClass};

/// A simulated disk node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    Root,
    Data,
    Ctl,
    Stat,
}

impl Node {
    fn path(self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Data => 2,
            Self::Ctl => 3,
            Self::Stat => 4,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Root => "/",
            Self::Data => "data",
            Self::Ctl => "ctl",
            Self::Stat => "stat",
        }
    }

    fn is_dir(self) -> bool {
        self == Self::Root
    }
}

/// A RAM disk with latency accounting.
#[derive(Clone, Debug)]
pub struct DiskSim {
    data: Vec<u8>,
    /// Simulated read latency, microseconds.
    pub read_latency_us: u64,
    /// Simulated write latency, microseconds.
    pub write_latency_us: u64,
    reads: u64,
    writes: u64,
    bytes_read: u64,
    bytes_written: u64,
}

impl Default for DiskSim {
    fn default() -> Self {
        Self::new(1 << 20)
    }
}

impl DiskSim {
    /// A disk with an initial capacity.
    pub fn new(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
            read_latency_us: 50,
            write_latency_us: 100,
            reads: 0,
            writes: 0,
            bytes_read: 0,
            bytes_written: 0,
        }
    }

    /// The bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// The counters.
    pub fn counters(&self) -> (u64, u64, u64, u64) {
        (self.reads, self.writes, self.bytes_read, self.bytes_written)
    }

    /// The simulated time spent so far, microseconds.
    pub fn elapsed_us(&self) -> u64 {
        self.reads * self.read_latency_us + self.writes * self.write_latency_us
    }

    fn ctl(&mut self, data: &[u8]) -> P9Result<()> {
        let text = String::from_utf8_lossy(data);
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.as_slice() {
                ["latency", read, write] => {
                    self.read_latency_us =
                        read.parse().map_err(|_| String::from("bad read latency"))?;
                    self.write_latency_us =
                        write.parse().map_err(|_| String::from("bad write latency"))?;
                }
                ["truncate", size] => {
                    let size: usize = size.parse().map_err(|_| String::from("bad size"))?;
                    self.data.resize(size, 0);
                }
                ["reset"] => {
                    self.data.clear();
                    self.reads = 0;
                    self.writes = 0;
                    self.bytes_read = 0;
                    self.bytes_written = 0;
                }
                [] => {}
                _ => return Err(String::from("usage: latency read write | truncate n | reset")),
            }
        }
        Ok(())
    }

    fn stat_text(&self) -> String {
        format!(
            "bytes {} reads {} writes {} read_latency_us {} write_latency_us {} elapsed_us {}\n",
            self.data.len(),
            self.reads,
            self.writes,
            self.read_latency_us,
            self.write_latency_us,
            self.elapsed_us()
        )
    }

    fn qid(&self, node: Node) -> Qid {
        if node.is_dir() {
            Qid::new(Qid::QTDIR, 0, node.path())
        } else {
            Qid::new(Qid::QTFILE, 0, node.path())
        }
    }

    fn stat_of(&self, node: Node) -> Stat {
        Stat {
            qid: self.qid(node),
            mode: if node.is_dir() { DMDIR | 0o555 } else { 0o666 },
            length: match node {
                Node::Data => self.data.len() as i64,
                Node::Stat => self.stat_text().len() as i64,
                _ => 0,
            },
            name: node.name().as_bytes().to_vec(),
            uid: b"disksim".to_vec(),
            gid: b"disksim".to_vec(),
            muid: b"disksim".to_vec(),
            ..Stat::default()
        }
    }

    fn read_node(&mut self, node: Node, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let data = match node {
            Node::Root => {
                let mut out = Vec::new();
                for child in [Node::Data, Node::Ctl, Node::Stat] {
                    if let Some(record) = self.stat_of(child).to_vec() {
                        out.extend_from_slice(&record);
                    }
                }
                out
            }
            Node::Data => self.data.clone(),
            Node::Ctl => Vec::new(),
            Node::Stat => self.stat_text().into_bytes(),
        };
        let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
        if offset >= data.len() {
            if node == Node::Data {
                self.reads += 1;
            }
            return Ok(0);
        }
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        if node == Node::Data {
            self.reads += 1;
            self.bytes_read += count as u64;
        }
        Ok(count)
    }
}

impl Handler for DiskSim {
    type Aux = Node;

    fn name(&self) -> &str {
        "disksim"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(Node::Root);
        Ok(self.qid(Node::Root))
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> P9Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> P9Result<Qid> {
        let node = fid.aux.ok_or_else(|| String::from("unknown fid"))?;
        if name == b".." {
            fid.aux = Some(Node::Root);
            return Ok(self.qid(Node::Root));
        }
        if node != Node::Root {
            return Err(String::from("not a directory"));
        }
        let next = match name {
            b"data" => Node::Data,
            b"ctl" => Node::Ctl,
            b"stat" => Node::Stat,
            _ => return Err(String::from("no such file")),
        };
        fid.aux = Some(next);
        Ok(self.qid(next))
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let node = fid.aux.ok_or_else(|| String::from("unknown fid"))?;
        self.read_node(node, offset, buf)
    }

    fn write(&mut self, fid: &mut Fid<Node>, offset: i64, data: &[u8]) -> P9Result<u32> {
        let node = fid.aux.ok_or_else(|| String::from("unknown fid"))?;
        match node {
            Node::Data => {
                let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
                if self.data.len() < offset + data.len() {
                    self.data.resize(offset + data.len(), 0);
                }
                self.data[offset..offset + data.len()].copy_from_slice(data);
                self.writes += 1;
                self.bytes_written += data.len() as u64;
                Ok(data.len() as u32)
            }
            Node::Ctl => {
                self.ctl(data)?;
                Ok(data.len() as u32)
            }
            _ => Err(String::from("permission denied")),
        }
    }

    fn stat(&mut self, fid: &Fid<Node>) -> P9Result<Stat> {
        Ok(self.stat_of(fid.aux.ok_or_else(|| String::from("unknown fid"))?))
    }

    fn volatility(&self, fid: &Fid<Node>) -> VolatilityClass {
        match fid.aux {
            Some(Node::Data) => VolatilityClass::Leased,
            _ => VolatilityClass::Volatile,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::{Msg, NOFID, Server};

    fn session() -> (DiskSim, Server<DiskSim>) {
        let mut fs = DiskSim::new(1024);
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        (fs, server)
    }

    fn compound_result(
        server: &mut Server<DiskSim>,
        fs: &mut DiskSim,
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
    fn data_round_trips_and_counts_latency() {
        let (mut fs, mut server) = session();
        assert!(matches!(
            server.handle(
                Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"data".to_vec()] },
                &mut fs
            ),
            Msg::Rwalk { .. }
        ));
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 2 }, &mut fs);
        assert!(matches!(
            server.handle(
                Msg::Twrite { tag: 4, fid: 1, offset: 0, data: b"hello".to_vec() },
                &mut fs
            ),
            Msg::Rwrite { count: 5, .. }
        ));
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 5, fid: 1, offset: 0, count: 100 }, &mut fs)
        else {
            panic!("read")
        };
        assert_eq!(data, b"hello");
        assert_eq!(fs.counters(), (1, 1, 5, 5));
        assert!(fs.elapsed_us() >= 150);
        assert_eq!(fs.bytes(), b"hello");
    }

    #[test]
    fn ctl_changes_latency_truncates_and_resets() {
        let (mut fs, mut server) = session();
        server.handle(
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ctl".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 1 }, &mut fs);
        let ctl = b"latency 7 9\ntruncate 64\n".to_vec();
        assert!(matches!(
            server.handle(Msg::Twrite { tag: 4, fid: 1, offset: 0, data: ctl }, &mut fs),
            Msg::Rwrite { count: 24, .. }
        ));
        assert_eq!(fs.read_latency_us, 7);
        assert_eq!(fs.write_latency_us, 9);
        assert_eq!(fs.bytes().len(), 64);
        server.handle(Msg::Twrite { tag: 5, fid: 1, offset: 0, data: b"reset".to_vec() }, &mut fs);
        assert!(fs.bytes().is_empty());
        assert_eq!(fs.counters(), (0, 0, 0, 0));
    }

    #[test]
    fn stat_reports_counters() {
        let (mut fs, mut server) = session();
        server.handle(
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"stat".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 4, fid: 1, offset: 0, count: 4096 }, &mut fs)
        else {
            panic!()
        };
        assert!(String::from_utf8_lossy(&data).contains("read_latency_us 50"));
    }

    #[test]
    fn extended_compound_and_leased_volatility() {
        use r9_9p::{FID_CURRENT, NOTAG, OREAD, OWRITE, VERSION_EXTENDED};
        let mut fs = DiskSim::new(1024);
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

        for (tag, name, fid, class) in [
            (2u16, "data", 1u32, VolatilityClass::Leased),
            (3, "ctl", 2, VolatilityClass::Volatile),
            (4, "stat", 3, VolatilityClass::Volatile),
        ] {
            let walk = Msg::Twalk {
                tag,
                fid: 0,
                newfid: fid,
                wname: vec![name.as_bytes().to_vec()],
            };
            let (reply, exts) = server.handle_extended(walk, &mut fs);
            assert!(matches!(reply, Msg::Rwalk { .. }));
            assert_eq!(exts.qid_volatility.unwrap().class(), Some(class));
        }

        let (reply, exts) =
            server.handle_extended(Msg::Topen { tag: 5, fid: 1, mode: OWRITE }, &mut fs);
        assert!(matches!(reply, Msg::Ropen { .. }));
        assert_eq!(exts.qid_volatility.unwrap().class(), Some(VolatilityClass::Leased));
        let write = Msg::Twrite { tag: 6, fid: 1, offset: 0, data: b"disk".to_vec() };
        let (reply, _) = server.handle_extended(write, &mut fs);
        assert!(matches!(reply, Msg::Rwrite { count: 4, .. }));

        let ops = [
            Msg::Twalk {
                tag: 20,
                fid: 0,
                newfid: FID_CURRENT,
                wname: vec![b"data".to_vec()],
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
                wname: vec![b"data".to_vec()],
            },
            Msg::Topen { tag: 31, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 32, fid: FID_CURRENT, offset: 0, count: 100 },
            Msg::Tclunk { tag: 33, fid: FID_CURRENT },
        ];
        let (completed, status, results) = compound_result(&mut server, &mut fs, 34, &ops);
        assert_eq!((completed, status), (4, r9_9p::COMPOUND_OK));
        assert!(matches!(&results[2], Msg::Rread { data, .. } if data == b"disk"));
    }
}
