use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use notify_r9::{
    DebounceConfig, Debouncer, ErrorKind, Event, EventKind, LeaseAdapter, LeaseRevoke, PollWatcher,
    QTLEASED, Qid, RecursiveMode, Snapshot, Stat, StatProvider, diff_snapshots,
};

#[derive(Default)]
struct MockFs {
    entries: BTreeMap<PathBuf, Stat>,
    dirs: BTreeSet<PathBuf>,
}

impl MockFs {
    fn new(root: &str) -> Self {
        let mut fs = Self::default();
        fs.insert_dir(root, 1, 1);
        fs
    }

    fn insert_dir(&mut self, path: &str, qid_path: u64, vers: u32) {
        self.dirs.insert(PathBuf::from(path));
        self.entries.insert(
            PathBuf::from(path),
            Stat::new(Qid::dir(qid_path, vers), 0, Some(SystemTime::UNIX_EPOCH)),
        );
    }

    fn insert_file(&mut self, path: &str, qid_path: u64, vers: u32, len: u64) {
        self.entries.insert(
            PathBuf::from(path),
            Stat::new(Qid::file(qid_path, vers), len, Some(SystemTime::UNIX_EPOCH)),
        );
    }

    fn remove(&mut self, path: &str) {
        self.entries.remove(Path::new(path));
        self.dirs.remove(Path::new(path));
    }
}

impl StatProvider for MockFs {
    fn stat(&self, path: &Path) -> io::Result<Stat> {
        self.entries
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing"))
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<notify_r9::DirEntry>> {
        if !self.dirs.contains(path) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "not a directory"));
        }
        let mut out = Vec::new();
        for (candidate, stat) in &self.entries {
            if candidate.parent() == Some(path) {
                out.push(notify_r9::DirEntry { path: candidate.clone(), stat: stat.clone() });
            }
        }
        Ok(out)
    }
}

fn immediate() -> PollWatcher<MockFs> {
    PollWatcher::with_debounce(MockFs::new("/watch"), DebounceConfig::immediate())
}

#[test]
fn qid_vers_bump_is_one_modify() {
    let mut fs = MockFs::new("/watch");
    fs.insert_file("/watch/a.txt", 10, 1, 3);
    let mut watcher = PollWatcher::with_debounce(fs, DebounceConfig::immediate());
    watcher.watch(Path::new("/watch"), RecursiveMode::NonRecursive).unwrap();
    let now = Instant::now();
    assert!(watcher.poll_at(now).unwrap().is_empty());

    watcher.provider_mut().insert_file("/watch/a.txt", 10, 2, 4);
    let events = watcher.poll_at(now).unwrap();
    assert_eq!(events, vec![Event::new(EventKind::Modify, "/watch/a.txt")]);

    let quiet = watcher.poll_at(now).unwrap();
    assert!(quiet.is_empty(), "an unchanged version must stay quiet: {quiet:?}");
}

#[test]
fn file_creation_and_deletion_are_reported() {
    let mut watcher = immediate();
    watcher.watch(Path::new("/watch"), RecursiveMode::NonRecursive).unwrap();
    let now = Instant::now();

    watcher.provider_mut().insert_file("/watch/new.rs", 42, 1, 9);
    assert_eq!(watcher.poll_at(now).unwrap(), vec![Event::new(EventKind::Create, "/watch/new.rs")]);

    watcher.provider_mut().remove("/watch/new.rs");
    assert_eq!(watcher.poll_at(now).unwrap(), vec![Event::new(EventKind::Remove, "/watch/new.rs")]);
}

#[test]
fn recursive_directory_diff_walks_children() {
    let mut fs = MockFs::new("/watch");
    fs.insert_dir("/watch/src", 2, 1);
    fs.insert_dir("/watch/src/deep", 3, 1);
    fs.insert_file("/watch/src/deep/lib.rs", 11, 1, 20);

    let mut watcher = PollWatcher::with_debounce(fs, DebounceConfig::immediate());
    watcher.watch(Path::new("/watch"), RecursiveMode::Recursive).unwrap();
    assert_eq!(watcher.snapshot().len(), 4);
    let now = Instant::now();
    watcher.poll_at(now).unwrap();

    watcher.provider_mut().insert_file("/watch/src/deep/lib.rs", 11, 2, 21);
    assert_eq!(
        watcher.poll_at(now).unwrap(),
        vec![Event::new(EventKind::Modify, "/watch/src/deep/lib.rs")]
    );

    watcher.provider_mut().insert_file("/watch/src/deep/mod.rs", 12, 1, 4);
    assert_eq!(
        watcher.poll_at(now).unwrap(),
        vec![Event::new(EventKind::Create, "/watch/src/deep/mod.rs")]
    );
}

#[test]
fn unchanged_versions_stay_quiet_across_polls() {
    let mut fs = MockFs::new("/watch");
    fs.insert_file("/watch/stable", 5, 7, 100);
    let mut watcher = PollWatcher::with_debounce(fs, DebounceConfig::immediate());
    watcher.watch(Path::new("/watch"), RecursiveMode::NonRecursive).unwrap();
    let now = Instant::now();
    for _ in 0..4 {
        assert!(watcher.poll_at(now).unwrap().is_empty());
    }
}

#[test]
fn rename_is_matched_by_qid_path() {
    let mut fs = MockFs::new("/watch");
    fs.insert_file("/watch/old.rs", 77, 3, 12);
    let mut watcher = PollWatcher::with_debounce(fs, DebounceConfig::immediate());
    watcher.watch(Path::new("/watch"), RecursiveMode::NonRecursive).unwrap();
    let now = Instant::now();
    watcher.poll_at(now).unwrap();

    watcher.provider_mut().remove("/watch/old.rs");
    watcher.provider_mut().insert_file("/watch/new.rs", 77, 3, 12);
    assert_eq!(
        watcher.poll_at(now).unwrap(),
        vec![Event::rename("/watch/old.rs", "/watch/new.rs")]
    );
}

#[test]
fn debouncer_coalesces_a_burst_and_releases_on_quiet() {
    let start = Instant::now();
    let mut debouncer =
        Debouncer::new(DebounceConfig::new(Duration::from_millis(100), Duration::from_secs(1)));
    assert!(debouncer.push(Event::new(EventKind::Modify, "a"), start).is_empty());
    assert!(
        debouncer
            .push(Event::new(EventKind::Modify, "a"), start + Duration::from_millis(20))
            .is_empty()
    );
    assert!(
        debouncer
            .push(Event::new(EventKind::Modify, "b"), start + Duration::from_millis(30))
            .is_empty()
    );
    assert!(debouncer.tick(start + Duration::from_millis(80)).is_empty());

    let ready = debouncer.tick(start + Duration::from_millis(140));
    assert_eq!(
        ready,
        vec![Event::new(EventKind::Modify, "a"), Event::new(EventKind::Modify, "b"),]
    );
}

#[test]
fn debouncer_drops_transient_create_remove_pairs() {
    let start = Instant::now();
    let mut debouncer =
        Debouncer::new(DebounceConfig::new(Duration::from_millis(50), Duration::from_secs(1)));
    debouncer.push(Event::new(EventKind::Create, "tmp"), start);
    debouncer.push(Event::new(EventKind::Remove, "tmp"), start);
    assert!(debouncer.tick(start + Duration::from_millis(60)).is_empty());
}

#[test]
fn lease_revoke_is_version_filtered() {
    let mut adapter = LeaseAdapter::new();
    let stat = Stat::new(Qid::new(QTLEASED, 4, 900), 10, None);
    adapter.observe("/watch/leased", &stat);

    let stale = LeaseRevoke::new(Qid::new(QTLEASED, 4, 900));
    assert_eq!(adapter.revoke(&stale).unwrap(), None);

    let fresh = LeaseRevoke::new(Qid::new(QTLEASED, 5, 900));
    assert_eq!(
        adapter.revoke(&fresh).unwrap(),
        Some(Event::new(EventKind::Modify, "/watch/leased"))
    );
    assert_eq!(adapter.version_of(900), Some(5));
    assert!(stat.qid.is_leased());
}

#[test]
fn lease_revoke_without_an_indexed_qid_uses_the_supplied_path() {
    let mut adapter = LeaseAdapter::new();
    let event = adapter
        .revoke(&LeaseRevoke::new(Qid::new(QTLEASED, 2, 1234)).with_path("/watch/new"))
        .unwrap();
    assert_eq!(event, Some(Event::new(EventKind::Modify, "/watch/new")));

    let err = adapter.revoke(&LeaseRevoke::new(Qid::file(0, 1))).unwrap_err();
    assert_eq!(err.kind, ErrorKind::UnknownQid);
}

#[test]
fn diff_only_recurses_when_asked() {
    let mut fs = MockFs::new("/watch");
    fs.insert_dir("/watch/sub", 2, 1);
    fs.insert_file("/watch/sub/x", 9, 1, 1);
    let shallow = Snapshot::scan(&fs, [(PathBuf::from("/watch"), RecursiveMode::NonRecursive)]);
    assert_eq!(shallow.len(), 2, "root plus its direct child directory");
    assert!(!shallow.contains(Path::new("/watch/sub/x")));
    let deep = Snapshot::scan(&fs, [(PathBuf::from("/watch"), RecursiveMode::Recursive)]);
    assert_eq!(deep.len(), 3);

    let mut fs2 = fs;
    fs2.insert_file("/watch/sub/x", 9, 2, 2);
    let changed = Snapshot::scan(&fs2, [(PathBuf::from("/watch"), RecursiveMode::Recursive)]);
    assert_eq!(
        diff_snapshots(&deep, &changed),
        vec![Event::new(EventKind::Modify, "/watch/sub/x")]
    );
}

#[test]
fn std_fs_provider_reads_qids_and_versions() {
    let root = std::env::temp_dir().join(format!(
        "notify-r9-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("file.txt");
    std::fs::write(&path, b"one").unwrap();

    let provider = notify_r9::FsStatProvider::new();
    let first = provider.stat(&path).unwrap();
    let entries = provider.read_dir(&root).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, path);

    std::thread::sleep(Duration::from_millis(10));
    std::fs::write(&path, b"two longer").unwrap();
    let second = provider.stat(&path).unwrap();
    assert_eq!(first.qid.path, second.qid.path, "inode identity survives a write");
    assert_ne!(first.qid.vers, second.qid.vers, "a write must bump Qid.vers");
    assert_eq!(second.length, 10);

    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&root).unwrap();
}
