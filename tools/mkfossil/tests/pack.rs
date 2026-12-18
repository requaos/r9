use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use fossil::dir::KIND_DIR;
use fossil::fs::{Fs, FsOptions};
use mkfossil::filedev::FileBlockDev;
use mkfossil::{decode_mode, pack, pack_with_index, verify, verify_with_index};

const MIB: u64 = 1024 * 1024;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "mkfossil-{}-{}-{}",
            std::process::id(),
            tag,
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn pattern(len: usize, seed: u32) -> Vec<u8> {
    (0..len).map(|i| (i.wrapping_mul(131).wrapping_add(seed as usize) ^ (i >> 8)) as u8).collect()
}

fn put(dir: &Path, rel: &str, bytes: &[u8], mode: u32) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
}

struct Stage {
    dir: PathBuf,
    dirs: u64,
    files: u64,
    bytes: u64,
    tool: Vec<u8>,
    data_bin: Vec<u8>,
    conf: Vec<u8>,
    dup: Vec<u8>,
}

fn build_stage(root: &Path) -> Stage {
    for d in ["bin", "etc", "copy", "var", "var/lib", "var/lib/nested", "var/lib/nested/deep"] {
        fs::create_dir_all(root.join(d)).unwrap();
        fs::set_permissions(root.join(d), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tool = pattern(200 * 1024, 7);
    let data_bin = pattern(150 * 1024, 23);
    let conf = b"root=/dev/sdF0\nconsole=ttyS0\n".to_vec();
    let dup = pattern(70 * 1024, 91);
    let empty: Vec<u8> = Vec::new();

    put(root, "bin/tool", &tool, 0o755);
    put(root, "bin/empty", &empty, 0o644);
    put(root, "etc/conf", &conf, 0o644);
    put(root, "var/lib/nested/deep/data.bin", &data_bin, 0o644);
    put(root, "bin/dup1", &dup, 0o644);
    put(root, "copy/dup2", &dup, 0o644);

    let bytes = (tool.len() + data_bin.len() + conf.len() + dup.len() * 2) as u64;
    Stage { dir: root.to_path_buf(), dirs: 7, files: 6, bytes, tool, data_bin, conf, dup }
}

type BoxedFs = Fs<FileBlockDev, ds::tpht::store::BoxedStore<{ venti::index::WORDS }>>;

fn read_all(fs: &mut BoxedFs, path: &[u8]) -> Vec<u8> {
    let entry = fs.lookup(path).unwrap();
    let mut out = vec![0u8; entry.size as usize];
    let mut done = 0usize;
    while done < out.len() {
        let n = fs.read(path, done as u64, &mut out[done..]).unwrap();
        assert!(n > 0);
        done += n;
    }
    out
}

#[test]
fn pack_roundtrip_modes_mtimes_and_dedup() {
    let tmp = TempDir::new("roundtrip");
    let stage_root = tmp.path.join("stage");
    fs::create_dir_all(&stage_root).unwrap();
    let stage = build_stage(&stage_root);
    let image = tmp.path.join("fossil.img");

    let stats = pack(&stage.dir, &image, 16, 64, true).unwrap();
    assert_eq!(stats.dirs, stage.dirs);
    assert_eq!(stats.files, stage.files);
    assert_eq!(stats.bytes, stage.bytes);
    assert_eq!(fs::metadata(&image).unwrap().len(), 16 * MIB);

    verify(&stage.dir, &image, 64).unwrap();

    let dev = FileBlockDev::open(&image).unwrap();
    let mut fs = Fs::open(dev, FsOptions::new(64 * MIB, 4 * MIB as usize)).unwrap();

    let snapshots = fs.snapshots().unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].name, b"initial");

    for (path, expected, mode) in [
        (&b"/bin/tool"[..], &stage.tool[..], 0o755u32),
        (&b"/etc/conf"[..], &stage.conf[..], 0o644u32),
        (&b"/var/lib/nested/deep/data.bin"[..], &stage.data_bin[..], 0o644u32),
        (&b"/bin/empty"[..], &[][..], 0o644u32),
    ] {
        let entry = fs.lookup(path).unwrap();
        assert_eq!(entry.size, expected.len() as u64);
        assert_eq!(decode_mode(entry.mtime), mode, "mode for {:?}", String::from_utf8_lossy(path));
        let host = stage.dir.join(String::from_utf8(path[1..].to_vec()).unwrap());
        let meta = fs::metadata(host).unwrap();
        assert_eq!(entry.mtime & ((1u64 << 52) - 1), meta.mtime() as u64);
        assert_eq!(read_all(&mut fs, path), expected);
    }

    let bin = fs.lookup(b"/bin").unwrap();
    assert_eq!(bin.kind, KIND_DIR);
    assert_eq!(decode_mode(bin.mtime), 0o755);

    let dup1 = fs.lookup(b"/bin/dup1").unwrap();
    let dup2 = fs.lookup(b"/copy/dup2").unwrap();
    assert_eq!(dup1.score, dup2.score, "identical files must share a Venti score");
    assert_eq!(read_all(&mut fs, b"/bin/dup1"), stage.dup);
    assert_eq!(read_all(&mut fs, b"/copy/dup2"), stage.dup);
}

#[test]
fn pack_with_disk_index_roundtrips_and_verifies_both_devices() {
    let tmp = TempDir::new("disk-index");
    let stage_root = tmp.path.join("stage");
    fs::create_dir_all(&stage_root).unwrap();
    let stage = build_stage(&stage_root);
    let image = tmp.path.join("fossil.img");
    let index_image = tmp.path.join("isect.img");

    let stats =
        pack_with_index(&stage.dir, &image, 16, 48, Some((&index_image, 8)), true).unwrap();
    assert_eq!(stats.dirs, stage.dirs);
    assert_eq!(stats.files, stage.files);
    assert_eq!(stats.bytes, stage.bytes);
    assert_eq!(fs::metadata(&image).unwrap().len(), 16 * MIB);
    assert_eq!(fs::metadata(&index_image).unwrap().len(), 8 * MIB);

    let mut magic = [0u8; 8];
    fs::File::open(&index_image).unwrap().read_exact(&mut magic).unwrap();
    assert_eq!(&magic, b"R9VIDX01");

    verify_with_index(&stage.dir, &image, Some(&index_image), 48).unwrap();

    let dev = FileBlockDev::open(&image).unwrap();
    let index_dev = FileBlockDev::open(&index_image).unwrap();
    let mut fs =
        Fs::open_with_disk_index(dev, index_dev, FsOptions::new(48 * MIB, 4 * MIB as usize))
            .unwrap();
    assert_eq!(fs.index_mode(), "disk");
    assert_eq!(fs.disk_index_stats().unwrap().cache_capacity, (48 * MIB / 64) as usize);
    assert_eq!(fs.snapshots().unwrap()[0].name, b"initial".to_vec());
    assert_eq!(read_all(&mut fs, b"/bin/tool"), stage.tool);
    assert_eq!(read_all(&mut fs, b"/var/lib/nested/deep/data.bin"), stage.data_bin);

    let mut corrupt_index = fs::OpenOptions::new().read(true).write(true).open(&index_image).unwrap();
    corrupt_index.seek(SeekFrom::Start(0)).unwrap();
    corrupt_index.write_all(&[0xA5u8; 16]).unwrap();
    corrupt_index.sync_all().unwrap();
    drop(corrupt_index);
    assert!(verify_with_index(&stage.dir, &image, Some(&index_image), 48).is_err());
}

#[test]
fn cli_prints_summary_and_runs_verify() {
    let tmp = TempDir::new("cli");
    let stage_root = tmp.path.join("stage");
    fs::create_dir_all(&stage_root).unwrap();
    let stage = build_stage(&stage_root);
    let image = tmp.path.join("out.img");

    let output = Command::new(env!("CARGO_BIN_EXE_mkfossil"))
        .arg("--from")
        .arg(&stage.dir)
        .arg("--out")
        .arg(&image)
        .arg("--size-mib")
        .arg("16")
        .arg("--budget-mib")
        .arg("48")
        .arg("--verify")
        .output()
        .unwrap();
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let expected = format!(
        "mkfossil: packed {} dirs, {} files ({} B) into {} (16 MiB)",
        stage.dirs,
        stage.files,
        stage.bytes,
        image.display()
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
    assert!(output.stderr.is_empty());
}

#[test]
fn verify_detects_corrupt_image() {
    let tmp = TempDir::new("corrupt");
    let stage_root = tmp.path.join("stage");
    fs::create_dir_all(&stage_root).unwrap();
    let stage = build_stage(&stage_root);
    let image = tmp.path.join("fossil.img");

    pack(&stage.dir, &image, 16, 64, false).unwrap();
    verify(&stage.dir, &image, 64).unwrap();

    let mut file = fs::OpenOptions::new().read(true).write(true).open(&image).unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.write_all(&[0xA5u8; 128]).unwrap();
    file.sync_all().unwrap();
    drop(file);

    assert!(verify(&stage.dir, &image, 64).is_err());

    let mut whole = Vec::new();
    fs::File::open(&image).unwrap().read_to_end(&mut whole).unwrap();
    assert_eq!(whole.len(), 16 * MIB as usize);
}

#[test]
fn error_paths() {
    let tmp = TempDir::new("errors");
    let stage_root = tmp.path.join("stage");
    fs::create_dir_all(&stage_root).unwrap();
    let stage = build_stage(&stage_root);
    let image = tmp.path.join("fossil.img");

    let missing_from = Command::new(env!("CARGO_BIN_EXE_mkfossil"))
        .arg("--out")
        .arg(&image)
        .arg("--size-mib")
        .arg("16")
        .output()
        .unwrap();
    assert!(!missing_from.status.success());
    assert!(String::from_utf8_lossy(&missing_from.stderr).contains("--from"));

    let too_small = Command::new(env!("CARGO_BIN_EXE_mkfossil"))
        .arg("--from")
        .arg(&stage.dir)
        .arg("--out")
        .arg(&image)
        .arg("--size-mib")
        .arg("8")
        .output()
        .unwrap();
    assert!(!too_small.status.success());
    assert!(String::from_utf8_lossy(&too_small.stderr).contains("16"));

    let missing_stage = tmp.path.join("does-not-exist");
    assert!(pack(&missing_stage, &image, 16, 64, false).is_err());

    let missing_out = Command::new(env!("CARGO_BIN_EXE_mkfossil"))
        .arg("--from")
        .arg(&stage.dir)
        .arg("--size-mib")
        .arg("16")
        .output()
        .unwrap();
    assert!(!missing_out.status.success());
    assert!(String::from_utf8_lossy(&missing_out.stderr).contains("--out"));

    let index_only = Command::new(env!("CARGO_BIN_EXE_mkfossil"))
        .arg("--from")
        .arg(&stage.dir)
        .arg("--out")
        .arg(&image)
        .arg("--size-mib")
        .arg("16")
        .arg("--index-out")
        .arg(tmp.path.join("isect.img"))
        .output()
        .unwrap();
    assert!(!index_only.status.success());
    assert!(String::from_utf8_lossy(&index_only.stderr).contains("--index-mib"));
}
