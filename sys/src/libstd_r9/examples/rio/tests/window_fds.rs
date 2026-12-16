//! Per-window descriptor budget: the `/srv` posting lives only until the
//! shell has opened it, and the window server needs one descriptor.

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::Arc;

use rio::desktop::{Posting, PostingGuard, ReleaseOnRead, SharedFile};

fn posting() -> Posting {
    Posting::new(File::open("/dev/null").unwrap())
}

#[test]
fn posting_is_released_once_the_client_sends_its_first_bytes() {
    let p = posting();
    let mut r = ReleaseOnRead { inner: io::Cursor::new(Vec::new()), posting: Some(p.clone()) };
    assert_eq!(r.read(&mut [0; 8]).unwrap(), 0);
    assert!(p.is_held(), "no client yet: the name must stay posted");
    r.inner = io::Cursor::new(b"Tversion".to_vec());
    assert_eq!(r.read(&mut [0; 8]).unwrap(), 8);
    assert!(!p.is_held(), "the client opened the service: its posting descriptor is closed");
}

#[test]
fn a_window_that_never_started_releases_its_posting() {
    let p = posting();
    drop(PostingGuard(p.clone()));
    assert!(!p.is_held());
}

#[test]
fn one_descriptor_serves_reads_and_writes() {
    let file = Arc::new(File::options().read(true).write(true).open("/dev/null").unwrap());
    let mut reader = SharedFile(Arc::clone(&file));
    let mut writer = reader.clone();
    writer.write_all(b"Rversion").unwrap();
    writer.flush().unwrap();
    assert_eq!(reader.read(&mut [0; 4]).unwrap(), 0);
    assert_eq!(Arc::strong_count(&file), 3);
}
