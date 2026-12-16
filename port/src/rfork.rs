//! rfork(2) flag bits: the one definition both arch crates import.
//!
//! Bits 0–6 and 10–14 follow the Plan 9 ABI. Both architectures accept
//! `RFNOMNT` (the donor's `noattach`) and support r9's `RFNOLEGACY` (18)
//! and `RFSTACK` (19).
//!
//! This file is also compiled into xtask (`#[path]`) to generate
//! `sys/include/rfork.h`, so it must use nothing outside `core` and no
//! `crate::` path.

macro_rules! rfork_flags {
    ($( $(#[$doc:meta])* $name:ident = 1 << $bit:literal; )*) => {
        $( $(#[$doc])* pub const $name: u64 = 1 << $bit; )*
        /// Every flag as (C name, value), in declaration order.
        pub const ALL: &[(&str, u64)] = &[ $( (stringify!($name), $name), )* ];
    };
}

rfork_flags! {
    RFNAMEG = 1 << 0;
    RFENVG = 1 << 1;
    RFFDG = 1 << 2;
    RFNOTEG = 1 << 3;
    RFPROC = 1 << 4;
    RFMEM = 1 << 5;
    RFNOWAIT = 1 << 6;
    RFCNAMEG = 1 << 10;
    RFCENVG = 1 << 11;
    RFCFDG = 1 << 12;
    RFREND = 1 << 13;
    /// No mounts and no `#` attaches but `| d e c p`, for the group and
    /// every group made from it (the donor's `noattach`).
    RFNOMNT = 1 << 14;
    /// Restrict access to legacy mounts; inherited across fork.
    RFNOLEGACY = 1 << 18;
    /// r9 only: the child is a thread of the parent's address space.
    /// With `RFPROC | RFMEM` the fork shares the parent's stack pages
    /// with the child — every page of the stack segment (x86_64's top
    /// page, the Tos, excepted: it stays the child's own copy) and the
    /// attached segment the parent is running on — and the child
    /// starts on the stack pointer that is rfork's SECOND argument
    /// (the wire slot after the flag; 16-byte aligned), not on the
    /// parent's stack: a thread that borrowed the spawner's frames
    /// reads the same bytes the spawner writes.  The pages a fork
    /// shares this way are never swapped out while either holds them.
    RFSTACK = 1 << 19;
}

/// Index into `ALL` of the first r9-specific flag.
pub const FIRST_R9_ONLY: usize = 12;
