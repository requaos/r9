//! Plan 9 qids and the subset of a `stat(5)` record the watcher needs.

/// `QTDIR`: the entry is a directory.
pub const QTDIR: u8 = 0x80;
/// `QTAPPEND`: the file is append-only.
pub const QTAPPEND: u8 = 0x40;
/// `QTEXCL`: the file is exclusive-open.
pub const QTEXCL: u8 = 0x20;
/// `QTMOUNT`: the file is a mounted channel.
pub const QTMOUNT: u8 = 0x10;
/// `QTAUTH`: the file is an authentication file.
pub const QTAUTH: u8 = 0x08;
/// `QTTMP`: the file is not backed up.
pub const QTTMP: u8 = 0x04;
/// A plain file has no type bits.
pub const QTFILE: u8 = 0x00;

/// The volatility class a lease-aware server reports for a `QTLEASED`
/// name.  It shares bit 6 with `QTAPPEND`; the `stat(5)` qid type never
/// carries it, the 9P2000.aead volatility extension does.
pub const QTLEASED: u8 = 0x40;

/// A file's identity at its server: `Qid.path` names it and `Qid.vers`
/// changes whenever its contents or directory listing change.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct Qid {
    pub path: u64,
    pub vers: u32,
    pub qtype: u8,
}

impl Qid {
    pub const fn new(qtype: u8, vers: u32, path: u64) -> Self {
        Self { path, vers, qtype }
    }

    pub const fn file(path: u64, vers: u32) -> Self {
        Self::new(QTFILE, vers, path)
    }

    pub const fn dir(path: u64, vers: u32) -> Self {
        Self::new(QTDIR, vers, path)
    }

    pub const fn is_dir(self) -> bool {
        self.qtype & QTDIR != 0
    }

    /// Whether the name belongs to the server's leased class.
    pub const fn is_leased(self) -> bool {
        self.qtype & QTLEASED != 0
    }

    /// A version bump is the only change signal `Qid.path` polling has.
    pub const fn version_changed(self, newer: Qid) -> bool {
        self.vers != newer.vers
    }
}
