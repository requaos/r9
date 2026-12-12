//! A minimal `mkpaqfs` for tests: the same big-endian header, block
//! headers, `PaqDir` records, trailer and seed-0 adler32, so the server
//! reads a real paqfs layout and not a private one.

use paqfs::image::{BLOCK_MAGIC, HEADER_MAGIC, TRAILER_MAGIC, VERSION, paq_adler32};
use paqfs::sha1::sha1;

const BIG_HEADER_MAGIC: u16 = 0x25a9;
const BIG_BLOCK_MAGIC: u16 = 0x91a8;

const DIR_BLOCK: u8 = 0;
const DATA_BLOCK: u8 = 1;
const POINTER_BLOCK: u8 = 2;

#[derive(Clone)]
enum Spec {
    File { name: &'static str, data: Vec<u8>, mode: u32, mtime: u32 },
    Dir { name: &'static str, mode: u32, mtime: u32, children: Vec<Spec> },
}

#[derive(Clone)]
struct Entry {
    qid: u32,
    mode: u32,
    mtime: u32,
    length: u32,
    offset: u32,
    name: Vec<u8>,
    uid: Vec<u8>,
    gid: Vec<u8>,
}

impl Entry {
    fn size(&self) -> usize {
        28 + self.name.len() + self.uid.len() + self.gid.len()
    }
}

struct Writer {
    out: Vec<u8>,
    blocksize: usize,
    compress: bool,
    big: bool,
    qid: u32,
}

fn put16(out: &mut [u8], at: usize, value: u16) {
    out[at..at + 2].copy_from_slice(&value.to_be_bytes());
}

fn put32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

impl Writer {
    fn new(blocksize: usize, compress: bool) -> Writer {
        Writer { out: Vec::new(), blocksize, compress, big: blocksize >= 65_536, qid: 1 }
    }

    fn header(&mut self, label: &[u8]) {
        let mut header = vec![0u8; 44];
        if self.big {
            put16(&mut header, 0, BIG_HEADER_MAGIC);
            put16(&mut header, 2, VERSION);
            put32(&mut header, 4, self.blocksize as u32);
        } else {
            put32(&mut header, 0, HEADER_MAGIC);
            put16(&mut header, 4, VERSION);
            put16(&mut header, 6, self.blocksize as u16);
        }
        put32(&mut header, 8, 1_234_567);
        header[12..12 + label.len()].copy_from_slice(label);
        self.out.extend_from_slice(&header);
    }

    fn block(&mut self, payload: &[u8], kind: u8) -> u32 {
        assert!(payload.len() <= self.blocksize);
        let mut full = payload.to_vec();
        full.resize(self.blocksize, 0);
        let compressed = if self.compress {
            miniz_oxide::deflate::compress_to_vec(&full, 6)
        } else {
            Vec::new()
        };
        let (data, encoding) = if !compressed.is_empty() && compressed.len() < self.blocksize {
            (compressed, 1u8)
        } else {
            (full.clone(), 0u8)
        };
        let offset = self.out.len() as u32;
        let mut header = vec![0u8; 12];
        if self.big {
            put16(&mut header, 0, BIG_BLOCK_MAGIC);
            put32(&mut header, 2, data.len() as u32);
        } else {
            put32(&mut header, 0, BLOCK_MAGIC);
            put16(&mut header, 4, data.len() as u16);
        }
        header[6] = kind;
        header[7] = encoding;
        put32(&mut header, 8, paq_adler32(&full));
        self.out.extend_from_slice(&header);
        self.out.extend_from_slice(&data);
        offset
    }

    fn entry(&mut self, spec: Spec) -> Entry {
        let qid = self.next_qid();
        match spec {
            Spec::File { name, data, mode, mtime } => {
                let mut pointer = vec![0u8; self.blocksize];
                let mut block = vec![0u8; self.blocksize];
                for (i, chunk) in data.chunks(self.blocksize).enumerate() {
                    block[..chunk.len()].copy_from_slice(chunk);
                    let offset = self.block(&block, DATA_BLOCK);
                    put32(&mut pointer, i * 4, offset);
                    block.fill(0);
                }
                let offset = self.block(&pointer, POINTER_BLOCK);
                Entry {
                    qid,
                    mode,
                    mtime,
                    length: data.len() as u32,
                    offset,
                    name: name.as_bytes().to_vec(),
                    uid: b"glenda".to_vec(),
                    gid: b"glenda".to_vec(),
                }
            }
            Spec::Dir { name, mode, mtime, children } => {
                let mut entries = Vec::new();
                for child in children {
                    entries.push(self.entry(child));
                }
                let mut records = Vec::new();
                for entry in &entries {
                    records.push(encode_entry(entry));
                }
                let mut pointer = vec![0u8; self.blocksize];
                let mut block = vec![0u8; self.blocksize];
                let mut used = 0usize;
                let mut slots = 0usize;
                for record in records {
                    if used + record.len() > self.blocksize {
                        let offset = self.block(&block, DIR_BLOCK);
                        put32(&mut pointer, slots * 4, offset);
                        slots += 1;
                        block.fill(0);
                        used = 0;
                    }
                    block[used..used + record.len()].copy_from_slice(&record);
                    used += record.len();
                }
                if used > 0 {
                    let offset = self.block(&block, DIR_BLOCK);
                    put32(&mut pointer, slots * 4, offset);
                }
                let offset = self.block(&pointer, POINTER_BLOCK);
                let length = entries.iter().map(|e| e.size() as u32).sum();
                Entry {
                    qid,
                    mode,
                    mtime,
                    length,
                    offset,
                    name: name.as_bytes().to_vec(),
                    uid: b"glenda".to_vec(),
                    gid: b"glenda".to_vec(),
                }
            }
        }
    }

    fn next_qid(&mut self) -> u32 {
        let qid = self.qid;
        self.qid += 1;
        qid
    }
}

fn encode_entry(entry: &Entry) -> Vec<u8> {
    let mut out = vec![0u8; entry.size()];
    put16(&mut out, 0, entry.size() as u16);
    put32(&mut out, 2, entry.qid);
    put32(&mut out, 6, entry.mode);
    put32(&mut out, 10, entry.mtime);
    put32(&mut out, 14, entry.length);
    put32(&mut out, 18, entry.offset);
    let mut at = 22;
    for string in [&entry.name, &entry.uid, &entry.gid] {
        put16(&mut out, at, (string.len() + 2) as u16);
        out[at + 2..at + 2 + string.len()].copy_from_slice(string);
        at += 2 + string.len();
    }
    out
}

pub fn deep_bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| b'a' + (i % 26) as u8).collect()
}

fn tree() -> Spec {
    Spec::Dir {
        name: "root",
        mode: 0x8000_0000 | 0o755,
        mtime: 1_000,
        children: vec![
            Spec::File {
                name: "hello",
                data: b"hello, paqfs\n".to_vec(),
                mode: 0o644,
                mtime: 1_001,
            },
            Spec::File { name: "empty", data: Vec::new(), mode: 0o600, mtime: 1_002 },
            Spec::Dir {
                name: "sub",
                mode: 0x8000_0000 | 0o755,
                mtime: 1_003,
                children: vec![Spec::File {
                    name: "deep.txt",
                    data: deep_bytes(1_100),
                    mode: 0o644,
                    mtime: 1_004,
                }],
            },
            Spec::File { name: "big.bin", data: deep_bytes(2_500), mode: 0o644, mtime: 1_005 },
        ],
    }
}

/// Build the fixture with `blocksize` (small or big form) and deflate on
/// or off.
pub fn build(blocksize: usize, compress: bool) -> Vec<u8> {
    let mut writer = Writer::new(blocksize, compress);
    writer.header(b"paqfs fixture");
    let spec = tree();
    let root = writer.entry(spec);
    let record = encode_entry(&root);
    let root_offset = writer.block(&record, DIR_BLOCK);

    let mut trailer = vec![0u8; 28];
    put32(&mut trailer, 0, TRAILER_MAGIC);
    put32(&mut trailer, 4, root_offset);
    let mut digest_input = writer.out.clone();
    digest_input.extend_from_slice(&trailer[..8]);
    let digest = sha1(&digest_input);
    trailer[8..].copy_from_slice(&digest);
    writer.out.extend_from_slice(&trailer);
    writer.out
}
