# Glaringly False / Stale Comments in Tier 4 Multi-Call Userland CLI Suites & Nixcfg

1. `sys/src/libstd_r9/examples/coreutils/src/cmd/bsplit.rs:1`:
   - Prior comment did not document that `bsplit` had hardcoded `std::io::stdin()` rather than accepting `stdin: &mut dyn Read`, unlike all other coreutils multi-call utilities.
2. `sys/src/libstd_r9/examples/coreutils/src/big.rs:238`:
   - `BigDec::pow`: doc comment did not note that negative exponents require bounded negation (i64::MIN underflow) and truncated u32 exponents on 64-bit systems.
3. `sys/src/libstd_r9/examples/archivetools/src/tar.rs:143`:
   - Tar header reading comments claimed standard PAX support, but did not note that malformed PAX length records where length <= space offset previously resulted in out-of-bounds slice indexing panics.
4. `sys/src/libstd_r9/examples/fstools/src/ext2.rs:125`:
   - `inode_offset`: assumed 1-based inode numbers without documenting that inode 0 in corrupt directory entries caused an underflow panic on `ino - 1`.
5. `sys/src/libstd_r9/examples/nettools/src/ip/snoopy.rs:347`:
   - `pcap_frames`: comment stated it handled pcap frames for both magics, but the code only read packet length as little-endian, misinterpreting big-endian captures.
