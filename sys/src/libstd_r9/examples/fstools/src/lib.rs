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

/// The names the boot images gave Harvey's tools: `hexportfs` is the
/// images' helper name for exportfs, and a leading `h` is their
/// convention for every other tool.
pub const IMAGE_ALIASES: &[(&str, &str)] = &[("hexportfs", "exportfs")];

/// The tool `name` runs: itself when it is one, an image alias, or any
/// `h<tool>` the images stage (`hfdisk`, `hprep`, …).
pub fn canonical(name: &str) -> Option<&str> {
    if TOOLS.contains(&name) {
        return Some(name);
    }
    if let Some((_, tool)) = IMAGE_ALIASES.iter().find(|(alias, _)| *alias == name) {
        return Some(tool);
    }
    name.strip_prefix('h').filter(|tool| TOOLS.contains(tool))
}

#[cfg(test)]
mod tests {
    use super::{IMAGE_ALIASES, TOOLS, canonical};

    #[test]
    fn the_images_h_prefixed_names_are_aliases() {
        assert_eq!(canonical("fdisk"), Some("fdisk"));
        assert_eq!(canonical("hfdisk"), Some("fdisk"));
        assert_eq!(canonical("hprep"), Some("prep"));
        assert_eq!(canonical("hexportfs"), Some("exportfs"));
        assert_eq!(canonical("hnotatool"), None);
        for (alias, _) in IMAGE_ALIASES {
            assert!(!TOOLS.contains(alias), "{alias} is a tool of its own");
        }
        assert!(!TOOLS.contains(&"exportfs"));
    }
}
