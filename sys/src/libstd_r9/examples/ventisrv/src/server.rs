//! `VentiServer`: framed Venti RPCs over one `VentiStore`.
//!
//! A connection opens with `Thello`; every later request is answered in
//! order until `Tgoodbye` or end of file.  Writes are deduplicated by the
//! store's own score check (`VentiStore::put`), and a read re-hashes the
//! plaintext before it is returned (`VentiStore::get`), so the
//! server adds no second cache: the block it names is the block it sends.
//! `Tsync` is answered `Rsync`; the store flushes the device after every
//! payload and tag, so a completed write is already durable.

use std::io::{self, Read, Write};

use ds::tpht::store::BoxedStore;
use venti::VentiError;
use venti::blockdev::BlockDevice;
use venti::compress::Compressor;
use venti::disk_index::DiskIndex;
use venti::index::WORDS;
use venti::store::{OpenOptions, OpenReport, VentiStore};
use venti::tag::BlockType;

use crate::proto::{MAX_FRAME, Message, Type, VERSION, read_message, write_message};

/// The store's memory budget when the caller names none: 64 MiB.
pub const DEFAULT_BUDGET: u64 = 64 * 1024 * 1024;

/// The disk index's hot RAM cache budget: half the store budget, 32 MiB.
pub const DEFAULT_INDEX_BUDGET: u64 = DEFAULT_BUDGET / 2;

/// A server's counters, cumulative over its conversations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Conversations opened with `Thello`.
    pub hellos: u64,
    /// `Tping`s answered.
    pub pings: u64,
    /// Blocks read and score-verified.
    pub reads: u64,
    /// Block writes accepted.
    pub writes: u64,
    /// Writes whose plaintext the store already held.
    pub dedup_writes: u64,
    /// `Tsync`s answered.
    pub syncs: u64,
    /// `Tgoodbye`s seen.
    pub goodbyes: u64,
    /// Requests answered `Rerror`.
    pub errors: u64,
}

/// A Venti server over one device.
pub struct VentiServer<D: BlockDevice> {
    store: VentiStore<D, BoxedStore<WORDS>>,
    stats: Stats,
}

impl<D: BlockDevice> VentiServer<D> {
    /// Serve an already-open store.
    pub fn new(store: VentiStore<D, BoxedStore<WORDS>>) -> VentiServer<D> {
        VentiServer { store, stats: Stats::default() }
    }

    /// Open the store on `dev` with `budget_bytes` and serve it.
    pub fn open(dev: D, budget_bytes: u64) -> Result<(VentiServer<D>, OpenReport), VentiError> {
        let (store, report) =
            VentiStore::open_heap(dev, OpenOptions { budget_bytes, sizing: None })?;
        Ok((VentiServer::new(store), report))
    }

    /// Open the store on `dev` over a disk-backed score index.
    pub fn open_with_disk_index<I: BlockDevice + 'static>(
        dev: D,
        index: DiskIndex<I>,
        budget_bytes: u64,
    ) -> Result<(VentiServer<D>, OpenReport), VentiError> {
        let (store, report) = VentiStore::<D, BoxedStore<WORDS>>::open_with_index(
            dev,
            index,
            OpenOptions { budget_bytes, sizing: None },
        )?;
        Ok((VentiServer::new(store), report))
    }

    /// Install a compressor; the default store carries none.
    pub fn set_compressor(&mut self, compressor: Box<dyn Compressor>) {
        self.store.set_compressor(compressor);
    }

    /// The store, for a caller's report or corruption test.
    pub fn store(&self) -> &VentiStore<D, BoxedStore<WORDS>> {
        &self.store
    }

    /// The counters as they stand.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The store, consumed.
    pub fn into_store(self) -> VentiStore<D, BoxedStore<WORDS>> {
        self.store
    }

    /// Answer one framed conversation until `Tgoodbye` or end of file.
    ///
    /// The first message must be `Thello`; a connection that begins with
    /// anything else is answered `Rerror` and closed.  A frame that does
    /// not decode ends the conversation with an error — its tag cannot be
    /// trusted, so no `Rerror` is invented for it.
    pub fn serve<S: Read + Write>(&mut self, stream: &mut S) -> io::Result<Stats> {
        let mut greeted = false;
        while let Some(frame) = read_message(stream, MAX_FRAME)? {
            let Some((request, _)) = Message::decode(&frame) else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "a Venti message that is not one",
                ));
            };
            if !greeted {
                if request.kind() != Type::Thello {
                    self.stats.errors += 1;
                    let reply = rerror(request.tag(), "expected Thello");
                    self.write(stream, &reply)?;
                    break;
                }
                match self.handle(&request) {
                    Some(reply @ Message::Rhello { .. }) => {
                        greeted = true;
                        self.write(stream, &reply)?;
                    }
                    Some(reply) => {
                        self.write(stream, &reply)?;
                        break;
                    }
                    None => break,
                }
                continue;
            }
            match self.handle(&request) {
                Some(reply) => self.write(stream, &reply)?,
                None => break,
            }
        }
        Ok(self.stats)
    }

    fn write<S: Write>(&self, stream: &mut S, reply: &Message) -> io::Result<()> {
        let bytes = reply.to_vec().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "a reply the wire cannot say")
        })?;
        write_message(stream, &bytes)
    }

    /// Answer one request; `None` is `Tgoodbye`'s silence.
    pub fn handle(&mut self, request: &Message) -> Option<Message> {
        let tag = request.tag();
        Some(match request {
            Message::Thello { version, uid, .. } => {
                if *version != VERSION {
                    self.stats.errors += 1;
                    rerror(tag, "unsupported version")
                } else {
                    self.stats.hellos += 1;
                    Message::Rhello { tag, version: VERSION, uid: *uid }
                }
            }
            Message::Tping { .. } => {
                self.stats.pings += 1;
                Message::Rping { tag }
            }
            Message::Tsync { .. } => match self.store.flush() {
                Ok(()) => {
                    self.stats.syncs += 1;
                    Message::Rsync { tag }
                }
                Err(error) => {
                    self.stats.errors += 1;
                    rerror(tag, &format!("sync failed: {error:?}"))
                }
            },
            Message::Tgoodbye { .. } => {
                self.stats.goodbyes += 1;
                return None;
            }
            Message::Tread { score, block_type, count, .. } => {
                match self.read(*score, *block_type, *count) {
                    Ok(reply) => {
                        self.stats.reads += 1;
                        Message::Rread { tag, block_type: reply.0, data: reply.1 }
                    }
                    Err(words) => {
                        self.stats.errors += 1;
                        rerror(tag, &words)
                    }
                }
            }
            Message::Twrite { block_type, data, .. } => match self.write_block(*block_type, data) {
                Ok((score, fresh)) => {
                    self.stats.writes += 1;
                    if !fresh {
                        self.stats.dedup_writes += 1;
                    }
                    Message::Rwrite { tag, score }
                }
                Err(words) => {
                    self.stats.errors += 1;
                    rerror(tag, &words)
                }
            },
            _ => {
                self.stats.errors += 1;
                rerror(tag, "message type is not a request")
            }
        })
    }

    /// A read's block and its type, or the words of the refusal.
    fn read(&self, score: [u8; 32], block_type: u8, count: u32) -> Result<(u8, Vec<u8>), String> {
        let wanted = BlockType::from_u8(block_type).ok_or_else(|| "bad block type".to_string())?;
        let tag = match self.store.tag_of(&score) {
            Ok(tag) => tag,
            Err(VentiError::NotFound) => return Err("no block at that score".to_string()),
            Err(error) => return Err(format!("tag read failed: {error:?}")),
        };
        if tag.block_type != wanted as u8 {
            return Err("block type does not match the tag".to_string());
        }
        let data = match self.store.get(&score) {
            Ok(data) => data,
            Err(VentiError::Corrupt(_)) => return Err("block does not match its score".to_string()),
            Err(VentiError::NotFound) => return Err("no block at that score".to_string()),
            Err(error) => return Err(format!("block read failed: {error:?}")),
        };
        if data.len() > count as usize {
            return Err("the read's count is smaller than the block".to_string());
        }
        Ok((tag.block_type, data))
    }

    /// Store a block, deduplicated by score; `false` when it was present.
    fn write_block(&mut self, block_type: u8, data: &[u8]) -> Result<([u8; 32], bool), String> {
        let kind = BlockType::from_u8(block_type).ok_or_else(|| "bad block type".to_string())?;
        let outcome =
            self.store.put(kind, data).map_err(|error| format!("block write failed: {error:?}"))?;
        Ok((outcome.score, !outcome.already_present))
    }
}

/// An `Rerror` with `words` as its name.
fn rerror(tag: u16, words: &str) -> Message {
    Message::Rerror { tag, ename: words.as_bytes().to_vec() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filedev::FileBlockDev;
    use std::fs::File as StdFile;
    use std::time::{SystemTime, UNIX_EPOCH};
    use venti::blockdev::MemDevice;
    use venti::format;

    type TestServer = VentiServer<MemDevice>;

    fn store() -> (TestServer, OpenReport) {
        let mut dev = MemDevice::new(64 * 1024 * 1024);
        let _ = format::format(&mut dev).unwrap();
        VentiServer::open(dev, DEFAULT_BUDGET).unwrap()
    }

    /// A conversation in memory.
    #[derive(Default)]
    struct Duplex {
        input: Vec<u8>,
        at: usize,
        output: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.input.len().saturating_sub(self.at));
            buf[..n].copy_from_slice(&self.input[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn wire(requests: &[Message]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for request in requests {
            bytes.extend_from_slice(&request.to_vec().unwrap());
        }
        bytes
    }

    fn talk<D: BlockDevice>(
        server: &mut VentiServer<D>,
        requests: &[Message],
    ) -> (io::Result<Stats>, Vec<Message>) {
        let mut conn = Duplex { input: wire(requests), ..Duplex::default() };
        let outcome = server.serve(&mut conn);
        let mut replies = Vec::new();
        let mut rest = conn.output.as_slice();
        while !rest.is_empty() {
            let (reply, took) = Message::decode(rest).expect("a whole reply");
            replies.push(reply);
            rest = &rest[took..];
        }
        (outcome, replies)
    }

    fn hello(tag: u16) -> Message {
        Message::Thello { tag, version: VERSION, uid: 1 }
    }

    #[test]
    fn hello_ping_sync_and_goodbye_are_answered_in_order() {
        let (mut server, report) = store();
        assert!(report.store_blocks >= 64);
        let requests = vec![
            hello(0),
            Message::Tping { tag: 1 },
            Message::Tsync { tag: 2 },
            Message::Tgoodbye { tag: 3 },
        ];
        let (outcome, replies) = talk(&mut server, &requests);
        assert_eq!(
            replies,
            vec![
                Message::Rhello { tag: 0, version: VERSION, uid: 1 },
                Message::Rping { tag: 1 },
                Message::Rsync { tag: 2 },
            ]
        );
        outcome.unwrap();
        let stats = server.stats();
        assert_eq!((stats.hellos, stats.pings, stats.syncs, stats.goodbyes), (1, 1, 1, 1));
    }

    #[test]
    fn a_connection_that_does_not_greet_is_refused() {
        let (mut server, _) = store();
        let (outcome, replies) = talk(&mut server, &[Message::Tping { tag: 7 }]);
        assert!(outcome.is_ok());
        assert_eq!(replies, vec![rerror(7, "expected Thello")]);
        assert_eq!(server.stats().errors, 1);
    }

    #[test]
    fn unsupported_hello_version_is_refused_and_closes_session() {
        let (mut server, _) = store();
        let (outcome, replies) = talk(
            &mut server,
            &[
                Message::Thello { tag: 1, version: VERSION + 1, uid: 1 },
                Message::Tping { tag: 2 },
            ],
        );
        assert!(outcome.is_ok());
        assert_eq!(replies, vec![rerror(1, "unsupported version")]);
        assert_eq!(server.stats().hellos, 0);
        assert_eq!(server.stats().pings, 0);
        assert_eq!(server.stats().errors, 1);
    }

    #[test]
    fn write_is_deduplicated_and_read_returns_the_exact_block() {
        let (mut server, _) = store();
        let data = b"the same plaintext, twice".to_vec();
        let requests = vec![
            hello(0),
            Message::Twrite { tag: 1, block_type: 0, data: data.clone() },
            Message::Twrite { tag: 2, block_type: 0, data: data.clone() },
        ];
        let (_, replies) = talk(&mut server, &requests);
        let score = match &replies[1] {
            Message::Rwrite { score, .. } => *score,
            other => panic!("expected Rwrite, got {other:?}"),
        };
        assert_eq!(replies[2], Message::Rwrite { tag: 2, score });
        assert!(server.store().get(&score).unwrap() == data);
        assert_eq!(server.stats().writes, 2);
        assert_eq!(server.stats().dedup_writes, 1);

        let (_, replies) = talk(
            &mut server,
            &[hello(3), Message::Tread { tag: 4, score, block_type: 0, count: 65_536 }],
        );
        assert_eq!(replies[1], Message::Rread { tag: 4, block_type: 0, data });
        assert_eq!(server.stats().reads, 1);
    }

    #[test]
    fn a_missing_score_and_a_wrong_block_type_are_rerrors() {
        let (mut server, _) = store();
        let data = b"typed".to_vec();
        let (_, replies) =
            talk(&mut server, &[hello(0), Message::Twrite { tag: 1, block_type: 1, data }]);
        let score = match &replies[1] {
            Message::Rwrite { score, .. } => *score,
            other => panic!("expected Rwrite, got {other:?}"),
        };
        let (_, replies) = talk(
            &mut server,
            &[
                hello(2),
                Message::Tread { tag: 3, score: [0x5A; 32], block_type: 0, count: 65_536 },
                Message::Tread { tag: 4, score, block_type: 0, count: 65_536 },
                Message::Tread { tag: 5, score, block_type: 1, count: 2 },
            ],
        );
        assert_eq!(replies[1], rerror(3, "no block at that score"));
        assert_eq!(replies[2], rerror(4, "block type does not match the tag"));
        assert_eq!(replies[3], rerror(5, "the read's count is smaller than the block"));
    }

    #[test]
    fn a_corrupt_payload_is_refused_by_its_score() {
        let (mut server, _) = store();
        let (_, replies) = talk(
            &mut server,
            &[hello(0), Message::Twrite { tag: 1, block_type: 0, data: vec![1; 4096] }],
        );
        let score = match &replies[1] {
            Message::Rwrite { score, .. } => *score,
            other => panic!("expected Rwrite, got {other:?}"),
        };
        // The store's own device: find the payload and flip one byte.
        let entry = server.store().entry_of(&score).expect("the entry");
        let at = server
            .store()
            .geometry()
            .payload_addr(entry.block, entry.tag.offset)
            .expect("the payload address");
        let mut dev = server.into_store().into_device();
        dev.bytes_mut()[at as usize] ^= 0xFF;
        let (store, _) =
            VentiStore::open_heap(dev, OpenOptions { budget_bytes: DEFAULT_BUDGET, sizing: None })
                .expect("the image reopens");
        let mut server = VentiServer::new(store);
        let (_, replies) = talk(
            &mut server,
            &[hello(2), Message::Tread { tag: 3, score, block_type: 0, count: 65_536 }],
        );
        assert_eq!(replies[1], rerror(3, "block does not match its score"));
        assert_eq!(server.stats().errors, 1);
    }

    #[test]
    fn a_truncated_or_oversized_frame_ends_the_conversation_safely() {
        let (mut server, _) = store();
        let good = hello(0).to_vec().unwrap();
        let mut short = good.clone();
        short.truncate(good.len() - 1);
        let mut conn = Duplex { input: short, ..Duplex::default() };
        assert!(server.serve(&mut conn).is_ok());
        assert!(conn.output.is_empty());

        let mut conn = Duplex { input: 3u32.to_le_bytes().to_vec(), ..Duplex::default() };
        assert!(server.serve(&mut conn).is_err());

        let mut conn =
            Duplex { input: (MAX_FRAME as u32 + 1).to_le_bytes().to_vec(), ..Duplex::default() };
        assert!(server.serve(&mut conn).is_err());

        // A frame whose type is unknown is an error, not a panic.
        let mut bytes = good;
        bytes[4] = 200;
        let mut conn = Duplex { input: bytes, ..Duplex::default() };
        assert!(server.serve(&mut conn).is_err());
    }

    #[test]
    fn the_protocol_refuses_a_block_over_64k_at_decode() {
        let message = Message::Twrite { tag: 0, block_type: 0, data: vec![0; 65_537] };
        assert!(message.to_vec().is_none());
        // And a Tread count past the block bound.
        let mut bytes =
            Message::Tread { tag: 0, score: [0; 32], block_type: 0, count: 1 }.to_vec().unwrap();
        bytes[7 + 32 + 1..7 + 32 + 5].copy_from_slice(&65_537u32.to_le_bytes());
        assert!(Message::decode(&bytes).is_none());
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("ventisrv-srv-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn a_file_device_formats_opens_and_serves() {
        let path = temp_path("serve");
        let file = StdFile::create(&path).unwrap();
        file.set_len(16 * 1024 * 1024).unwrap();
        drop(file);
        let mut dev = FileBlockDev::open(&path).unwrap();
        let _ = format::format(&mut dev).unwrap();
        let (mut server, report) = VentiServer::open(dev, DEFAULT_BUDGET).unwrap();
        assert!(report.store_blocks >= 64);
        let data = b"on a file".to_vec();
        let (_, replies) = talk(
            &mut server,
            &[hello(0), Message::Twrite { tag: 1, block_type: 0, data: data.clone() }],
        );
        let score = match &replies[1] {
            Message::Rwrite { score, .. } => *score,
            other => panic!("expected Rwrite, got {other:?}"),
        };
        drop(server);
        let dev = FileBlockDev::open(&path).unwrap();
        let (mut server, _) = VentiServer::open(dev, DEFAULT_BUDGET).unwrap();
        let (_, replies) = talk(
            &mut server,
            &[hello(2), Message::Tread { tag: 3, score, block_type: 0, count: 65_536 }],
        );
        assert_eq!(replies[1], Message::Rread { tag: 3, block_type: 0, data });
        drop(server);
        let _ = std::fs::remove_file(path);
    }
}
