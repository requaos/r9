mod common;

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use r9_git::repo::pack_loose_objects;

fn pack_files(objects_dir: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let pack_dir = objects_dir.join("pack");
    if let Ok(rd) = fs::read_dir(&pack_dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.starts_with("pack-") && name.ends_with(".pack") {
                v.push(p);
            }
        }
    }
    v.sort();
    v
}

fn idx_for(pack: &Path) -> PathBuf {
    pack.with_extension("idx")
}

fn digest(path: &Path) -> String {
    let bytes = fs::read(path).expect("read for digest");
    blake3::hash(&bytes).to_hex().to_string()
}

fn loose_files(objects_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(objects_dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
                if let Ok(inner) = fs::read_dir(&p) {
                    for e in inner.flatten() {
                        if e.path().is_file() {
                            out.push(e.path());
                        }
                    }
                }
            }
        }
    }
    out.sort();
    out
}

#[test]
fn geometric_repack_preserves_base_pack_byte_for_byte_and_inode() {
    let dir = common::tmp_dir("geom");
    common::r9_ok(&dir, &["init", "."]);

    // Large base history: many unique blobs + trees + commit => one large base pack.
    for i in 0..80 {
        common::write(
            &dir.join(format!("base/file-{i:03}.txt")),
            format!("base file {i} content {}\n", "x".repeat(40 + i)).as_bytes(),
        );
    }
    common::r9_ok(&dir, &["add", "."]);
    common::r9_ok(&dir, &["commit", "-m", "large base commit"]);
    common::r9_ok(&dir, &["repack", "--geometric=2"]);

    let objects = dir.join(".git/objects");
    let after_base = pack_files(&objects);
    assert_eq!(after_base.len(), 1, "base pack created: {after_base:?}");
    let base_pack = after_base[0].clone();
    let base_idx = idx_for(&base_pack);
    assert!(base_pack.is_file() && base_idx.is_file());

    let base_pack_digest = digest(&base_pack);
    let base_idx_digest = digest(&base_idx);
    let base_pack_meta = fs::metadata(&base_pack).unwrap();
    let base_idx_meta = fs::metadata(&base_idx).unwrap();
    let base_mtime = (base_pack_meta.mtime(), base_pack_meta.mtime_nsec());
    let base_ino = base_pack_meta.ino();
    let base_idx_mtime = (base_idx_meta.mtime(), base_idx_meta.mtime_nsec());
    let base_idx_ino = base_idx_meta.ino();

    // Several small incremental commits, each packed into its own incremental pack.
    let mut small_pack_counts = Vec::new();
    for i in 0..3 {
        common::write(
            &dir.join("incremental.txt"),
            format!("incremental change number {i}\n").as_bytes(),
        );
        common::r9_ok(&dir, &["add", "incremental.txt"]);
        common::r9_ok(&dir, &["commit", "-m", &format!("small commit {i}")]);
        let hash = pack_loose_ok(&dir);
        let packs = pack_files(&objects);
        assert!(
            packs.iter().any(|p| p.file_name().unwrap().to_str().unwrap().contains(&hash)),
            "small pack {hash} exists: {packs:?}"
        );
        small_pack_counts.push(3u64);
    }
    // Plus one small commit left loose for gc to absorb.
    common::write(&dir.join("loose.txt"), b"loose change for gc\n");
    common::r9_ok(&dir, &["add", "loose.txt"]);
    common::r9_ok(&dir, &["commit", "-m", "loose commit"]);

    let before_gc_packs = pack_files(&objects);
    assert_eq!(before_gc_packs.len(), 4, "base + 3 small packs: {before_gc_packs:?}");
    let before_gc_loose = loose_files(&objects);
    assert!(!before_gc_loose.is_empty(), "loose objects present before gc");

    // Default gc is geometric (r=2): small packs + loose merge; base untouched.
    let out = common::r9_ok(&dir, &["gc", "--stats"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    for key in ["hits=", "misses=", "evictions=", "pages_resident="] {
        assert!(stdout.contains(key), "gc --stats missing {key}:\n{stdout}");
    }

    // Base pack/idx: exact byte digest, mtime, and inode unchanged.
    assert!(base_pack.is_file(), "base pack must survive");
    assert!(base_idx.is_file(), "base idx must survive");
    assert_eq!(digest(&base_pack), base_pack_digest, "base pack BLAKE3 changed");
    assert_eq!(digest(&base_idx), base_idx_digest, "base idx BLAKE3 changed");
    let after_meta = fs::metadata(&base_pack).unwrap();
    assert_eq!((after_meta.mtime(), after_meta.mtime_nsec()), base_mtime);
    assert_eq!(after_meta.ino(), base_ino);
    let after_idx_meta = fs::metadata(&base_idx).unwrap();
    assert_eq!((after_idx_meta.mtime(), after_idx_meta.mtime_nsec()), base_idx_mtime);
    assert_eq!(after_idx_meta.ino(), base_idx_ino);

    // Small packs merged into one new pack; absorbed loose objects are gone.
    let after_gc_packs = pack_files(&objects);
    assert_eq!(after_gc_packs.len(), 2, "base + one merged pack: {after_gc_packs:?}");
    assert!(after_gc_packs.contains(&base_pack), "base pack retained");
    let merged = after_gc_packs.iter().find(|p| **p != base_pack).unwrap();
    let merged_idx = idx_for(merged);
    assert!(merged_idx.is_file(), "merged idx exists");
    let merged_count = pack_object_count(&merged_idx);
    let expected_small = small_pack_counts.iter().sum::<u64>() + loose_commit_objects();
    assert_eq!(
        merged_count, expected_small,
        "merged pack has small packs + loose objects"
    );
    for p in before_gc_packs.iter().filter(|p| **p != base_pack) {
        assert!(!p.exists(), "absorbed small pack unlinked: {}", p.display());
        let idx = idx_for(p);
        assert!(!idx.exists(), "absorbed small idx unlinked: {}", idx.display());
    }
    assert!(
        loose_files(&objects).is_empty(),
        "absorbed loose objects removed: {:?}",
        loose_files(&objects)
    );

    // The whole repository must pass host git's strict fsck.
    common::host_git_ok(&dir, &["fsck", "--strict"]);
}

fn pack_loose_ok(repo: &Path) -> String {
    pack_loose_objects(repo, 2)
        .expect("pack_loose_objects")
        .expect("loose objects existed")
}

fn loose_commit_objects() -> u64 {
    // One commit + one tree for root + one blob (loose.txt) + one root tree rewrite? The
    // root tree changes, nested base tree is reused packed. Manifest is: new blob,
    // new root tree, new commit = 3 objects.
    3
}

fn pack_object_count(idx: &Path) -> u64 {
    let bytes = fs::read(idx).expect("read idx");
    // v2 fanout ends at offset 8 + 255*4, big-endian count.
    let off = 8 + 255 * 4;
    u32::from_be_bytes(bytes[off..off + 4].try_into().unwrap()) as u64
}

#[test]
fn full_repack_refused_without_explicit_force_flag() {
    let dir = common::tmp_dir("fullrepack");
    common::r9_ok(&dir, &["init", "."]);
    common::write(&dir.join("a.txt"), b"one\n");
    common::r9_ok(&dir, &["add", "a.txt"]);
    common::r9_ok(&dir, &["commit", "-m", "base"]);
    common::r9_ok(&dir, &["repack", "--geometric=2"]);
    let objects = dir.join(".git/objects");
    assert_eq!(pack_files(&objects).len(), 1);

    // More loose commits, then a full repack request without force must be refused.
    common::write(&dir.join("b.txt"), b"two\n");
    common::r9_ok(&dir, &["add", "b.txt"]);
    common::r9_ok(&dir, &["commit", "-m", "second"]);

    for args in [
        vec!["gc", "--aggressive"],
        vec!["gc", "--full"],
        vec!["repack", "--full"],
        vec!["repack", "--aggressive"],
    ] {
        let out = common::r9_out(&dir, &args);
        assert!(
            !out.status.success(),
            "{} must be refused without --force-full-repack",
            args.join(" ")
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("force-full-repack"),
            "stderr should name --force-full-repack for {}: {err}",
            args.join(" ")
        );
        assert_eq!(pack_files(&objects).len(), 1, "refusal must not repack");
    }

    // Explicit force is accepted and folds loose objects into a full repack.
    common::r9_ok(&dir, &["gc", "--aggressive", "--force-full-repack"]);
    let out = common::r9_ok(&dir, &["gc", "--force-full-repack", "--stats"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("hits="));
    assert!(!pack_files(&objects).is_empty());
    common::host_git_ok(&dir, &["fsck", "--strict"]);
}
