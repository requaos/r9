#![allow(dead_code)]

use std::env;
use std::fs;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

pub const BLOCKSIZE: u32 = 512;
pub const MTIME: u32 = 1_700_000_123;

static NEXT: AtomicU64 = AtomicU64::new(0);

pub struct Scratch {
    path: PathBuf,
}

impl Scratch {
    pub fn new(tag: &str) -> Self {
        let path = env::temp_dir().join(format!(
            "r9-mkpaqfs-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn tree(&self) -> PathBuf {
        self.path.join("tree")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub struct Fixture {
    pub files: Vec<(String, Vec<u8>, u32)>,
    pub dirs: Vec<String>,
}

pub fn fixture() -> Fixture {
    let mut files = Vec::new();
    let compressible: Vec<u8> = "hello paqfs\n".bytes().cycle().take(4800).collect();
    files.push(("hello.txt".to_string(), compressible, 0o644));
    files.push(("bin/tool".to_string(), noise(3000, 0x1234), 0o755));
    files.push((
        "bin/script".to_string(),
        "#!/bin/rc\n".bytes().chain("echo hi\n".bytes().cycle().take(1600)).collect(),
        0o755,
    ));
    files.push(("bin/data".to_string(), noise(700, 0x9999), 0o644));
    files.push(("nested/a/b/c/deep.dat".to_string(), noise(1553, 0xabcd), 0o644));
    files.push(("empty.txt".to_string(), Vec::new(), 0o644));
    files.push((format!("long/{}.dat", "l".repeat(196)), noise(777, 0x7777), 0o644));
    files.push(("modes/readonly".to_string(), b"read me\n".to_vec(), 0o444));
    files.push(("modes/exec".to_string(), noise(33, 0x5), 0o555));
    files.push(("modes/weird".to_string(), b"weird\n".to_vec(), 0o751));
    files.push(("exact-block.bin".to_string(), noise(BLOCKSIZE as usize, 0x5151), 0o644));
    files.push(("two-blocks.bin".to_string(), noise(2 * BLOCKSIZE as usize, 0x5252), 0o644));
    for i in 0..40 {
        files.push((format!("many/f{i:03}"), vec![i as u8, 0xa5, 0x5a], 0o644));
    }
    let dirs = [
        "bin",
        "nested",
        "nested/a",
        "nested/a/b",
        "nested/a/b/c",
        "proc",
        "many",
        "modes",
        "empty",
        "long",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    Fixture { files, dirs }
}

pub fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

pub fn materialize(root: &Path, fixture: &Fixture) {
    fs::create_dir_all(root).unwrap();
    for dir in &fixture.dirs {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for (rel, content, mode) in &fixture.files {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(content).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(*mode)).unwrap();
    }
    fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
    for dir in &fixture.dirs {
        fs::set_permissions(root.join(dir), fs::Permissions::from_mode(0o755)).unwrap();
    }
}

pub fn host_listing(root: &Path, rel: &str) -> Vec<Vec<u8>> {
    let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
    let mut names: Vec<Vec<u8>> = fs::read_dir(dir)
        .unwrap()
        .map(|item| item.unwrap().file_name().as_bytes().to_vec())
        .collect();
    names.sort();
    names
}

pub fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_r9-mkpaqfs"));
    command.env_remove("KERNDATE").env_remove("SOURCE_DATE_EPOCH");
    command
}

pub fn header_time(image: &[u8]) -> u32 {
    u32::from_be_bytes(image[8..12].try_into().unwrap())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Walk every block header and return `(type, encoding)` pairs, asserting
/// the image's block chain lands exactly on the trailer.
pub fn scan_blocks(image: &[u8]) -> Vec<(u8, u8)> {
    let blocksize = u16::from_be_bytes(image[6..8].try_into().unwrap()) as usize;
    assert_eq!(
        u32::from_be_bytes(image[0..4].try_into().unwrap()),
        r9_mkpaqfs::writer::HEADER_MAGIC
    );
    let mut blocks = Vec::new();
    let mut offset = r9_mkpaqfs::writer::HEADER_SIZE;
    let end = image.len() - r9_mkpaqfs::writer::TRAILER_SIZE;
    while offset < end {
        assert_eq!(
            u32::from_be_bytes(image[offset..offset + 4].try_into().unwrap()),
            r9_mkpaqfs::writer::BLOCK_MAGIC,
            "block at {offset} has a bad magic"
        );
        let size = u16::from_be_bytes(image[offset + 4..offset + 6].try_into().unwrap()) as usize;
        let kind = image[offset + 6];
        let encoding = image[offset + 7];
        let stored = if encoding == 1 { size } else { blocksize };
        blocks.push((kind, encoding));
        offset += r9_mkpaqfs::writer::BLOCK_HEADER_SIZE + stored;
    }
    assert_eq!(offset, end, "block chain must land exactly on the trailer");
    blocks
}

pub fn verify_trailer(image: &[u8]) {
    let trailer = image.len() - r9_mkpaqfs::writer::TRAILER_SIZE;
    assert_eq!(
        u32::from_be_bytes(image[trailer..trailer + 4].try_into().unwrap()),
        r9_mkpaqfs::writer::TRAILER_MAGIC
    );
    use sha1::Digest as _;
    let mut hasher = sha1::Sha1::new();
    hasher.update(&image[..image.len() - 20]);
    let digest: [u8; 20] = hasher.finalize().into();
    assert_eq!(&image[image.len() - 20..], &digest, "trailer SHA-1");
}
