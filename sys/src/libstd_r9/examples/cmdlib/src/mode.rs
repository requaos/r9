//! The stat(5) mode bits the tools test, named as `libc.h` names them.
//!
//! A directory's mode is not its permissions alone: the high bits say
//! what kind of file it is and how it is kept (`DMAPPEND`, `DMEXCL`,
//! `DMAUTH`, `DMTMP`), and every list of a directory or a mode string
//! has to read them.  The values are `sys/include/libc.h`'s.

/// `DMDIR`: the file is a directory.
pub const DMDIR: u32 = 0x8000_0000;

/// `DMAPPEND`: the file is append-only.
pub const DMAPPEND: u32 = 0x4000_0000;

/// `DMEXCL`: the file may be open by one client at a time.
pub const DMEXCL: u32 = 0x2000_0000;

/// `DMAUTH`: the file is an authentication file.
pub const DMAUTH: u32 = 0x0800_0000;

/// `DMTMP`: the file is not backed up.
pub const DMTMP: u32 = 0x0400_0000;

#[cfg(test)]
mod tests {
    use super::*;

    /// `libc.h`: `DMDIR 0x80000000`, `DMAPPEND 0x40000000`,
    /// `DMEXCL 0x20000000`, `DMAUTH 0x08000000`, `DMTMP 0x04000000`.
    #[test]
    fn the_constants_are_libc_hs() {
        assert_eq!(DMDIR, 0x8000_0000);
        assert_eq!(DMAPPEND, 0x4000_0000);
        assert_eq!(DMEXCL, 0x2000_0000);
        assert_eq!(DMAUTH, 0x0800_0000);
        assert_eq!(DMTMP, 0x0400_0000);
    }

    /// The bits are disjoint, so a mask of them names the kind and the
    /// keeping of a file at once.
    #[test]
    fn the_bits_are_disjoint() {
        let all = DMDIR | DMAPPEND | DMEXCL | DMAUTH | DMTMP;
        assert_eq!(all.count_ones(), 5);
    }
}
