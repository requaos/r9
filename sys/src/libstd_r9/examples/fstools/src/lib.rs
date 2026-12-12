//! `fstools` — Harvey's disk, file-system and replication tools in one
//! multi-call binary.
//!
//! As `dossrv`, `fdisk`, `mk9660`… (the name the program was run under) it
//! is that tool; as `fstools <tool> …` it names the tool first.  `-l` lists
//! the names it answers to.

#![forbid(unsafe_code)]

pub mod archfs;
pub mod cli;
pub use cli::run;
pub mod crc;
pub mod ext2;
pub mod history;
pub mod lnfs;
pub mod mkfs;
pub mod replica;
pub mod srvfs;
pub mod stub;
pub mod wikifs;
pub mod fat;
pub mod fdisk;
pub mod iso9660;
pub mod partfs;
pub mod pipefs;
pub mod prep;

/// The tools this binary answers to.
pub const TOOLS: &[&str] = &[
    "fdisk", "prep", "partfs", "mbr", "format", "mkfs", "mkext", "exsort", "dump9660",
    "mk9660", "9660srv", "dossrv", "ext2srv", "srvfs", "pipefile", "archfs", "lnfs",
    "unlnfs", "wikifs", "history", "cdfs", "cfs", "cifs", "aquarela", "cwfs", "fscfs",
    "ramcfs", "ratfs", "srvold9p", "9nfs", "nfs", "applychanges", "applylog", "compactdb",
    "updatedb",
];
