pub unsafe fn outb(port: u16, b: u8) {
    #[cfg(not(test))]
    // SAFETY: CPL 0 port I/O: the caller (console/platform init and
    // drivers) supplies an architecturally valid port; `outb` writes al
    // to the port named by dx, touches no memory, and clobbers nothing.
    unsafe {
        core::arch::asm!("outb %al, %dx", in("dx") port, in("al") b, options(att_syntax));
    }
    #[cfg(test)]
    let _ = (port, b);
}

pub unsafe fn outl(port: u16, l: u32) {
    #[cfg(not(test))]
    // SAFETY: CPL 0 port I/O: the caller supplies an architecturally
    // valid port; `outl` writes eax to the port named by dx, touches no
    // memory, and clobbers nothing.
    unsafe {
        core::arch::asm!("outl %eax, %dx", in("dx") port, in("ax") l, options(att_syntax));
    }
    #[cfg(test)]
    let _ = (port, l);
}

pub unsafe fn inb(port: u16) -> u8 {
    #[cfg(not(test))]
    // SAFETY: CPL 0 port I/O: the caller supplies an architecturally
    // valid port; `inb` reads the port named by dx into al, and the
    // lateout operand fully initializes b; no memory is touched.
    unsafe {
        let b: u8;
        core::arch::asm!("inb %dx, %al", in("dx") port, lateout("al") b, options(att_syntax));
        b
    }
    #[cfg(test)]
    {
        let _ = port;
        0
    }
}

pub unsafe fn inl(port: u16) -> u32 {
    #[cfg(not(test))]
    // SAFETY: CPL 0 port I/O: the caller supplies an architecturally
    // valid port; `inl` reads the port named by dx into eax, and the
    // lateout operand fully initializes l; no memory is touched.
    unsafe {
        let l: u32;
        core::arch::asm!("inl %dx, %eax", in("dx") port, lateout("eax") l, options(att_syntax));
        l
    }
    #[cfg(test)]
    {
        let _ = port;
        0
    }
}
