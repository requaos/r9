//! Random bytes for r9: `#c/urandom`, the kernel's DRBG.

#![forbid(unsafe_code)]

use crate::sys::pal::raw;

pub fn fill_bytes(buf: &mut [u8]) {
    const PATH: &[u8] = b"#c/urandom\0";
    let fd = raw::open(PATH, 0);
    if fd < 0 {
        panic!("fill_bytes: cannot open #c/urandom");
    }
    let mut filled = 0;
    while filled < buf.len() {
        let n = raw::pread(fd as usize, &mut buf[filled..], raw::STREAM);
        if n <= 0 {
            panic!("fill_bytes: short read of #c/urandom");
        }
        filled += n as usize;
    }
    raw::close(fd as usize);
}
