//! `ls` uses `args_os` for non-UTF-8 paths and `MetadataExt` for stat(5)
//! fields. An output failure reports `ls: write error: ERRSTR` and exits
//! with the Plan 9 status `errors`.

use std::ffi::OsStr;
use std::fs::Metadata;
use std::io::{self, Write};
use std::os::r9::fs::MetadataExt;
use std::time::{SystemTime, UNIX_EPOCH};

/// The process's file system: the r9 records and listings as the core's.
struct TheFs;

impl ls::Fs for TheFs {
    fn metadata(&mut self, name: &OsStr) -> io::Result<ls::Stat> {
        Ok(stat(std::fs::metadata(name)?))
    }

    fn read_dir(&mut self, name: &OsStr) -> io::Result<Vec<(Vec<u8>, ls::Stat)>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(name)? {
            let entry = entry?;
            let name = entry.file_name().as_encoded_bytes().to_vec();
            entries.push((name, stat(entry.metadata()?)));
        }
        Ok(entries)
    }
}

/// One `Metadata` as the core's record: every stat(5) field, the type word
/// as the donor's `%C`, and the owners as the bytes the server sent.
fn stat(metadata: Metadata) -> ls::Stat {
    let qid = metadata.qid();
    ls::Stat {
        dev: metadata.dev(),
        qid: ls::Qid { path: qid.path, vers: qid.vers, typ: qid.typ },
        mode: metadata.mode(),
        length: metadata.length(),
        atime: metadata.atime(),
        mtime: metadata.mtime(),
        type_: metadata.type_(),
        uid: metadata.uid().as_encoded_bytes().to_vec(),
        gid: metadata.gid().as_encoded_bytes().to_vec(),
        muid: metadata.muid().as_encoded_bytes().to_vec(),
    }
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as u32)
        .unwrap_or(0);
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    let status = match ls::run(&args, &mut TheFs, now, &mut out, &mut err) {
        Ok(status) => status,
        Err(error) => {
            let _ = writeln!(err, "ls: write error: {error}");
            ls::STATUS_ERRORS.to_vec()
        }
    };
    let _ = out.flush();
    let _ = err.flush();
    std::os::r9::exit(&status);
}
