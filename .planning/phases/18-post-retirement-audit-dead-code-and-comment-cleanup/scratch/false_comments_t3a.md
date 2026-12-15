# False Comments Flagged by W2-T3A (for Wave 4)

- `sys/src/libstd_r9/examples/cpusrv/src/cpu_vfs.rs:7`: `/// The root qid path.` sits on `pub const QCLONE: u64 = 1;`, which is the `clone` file's qid path (matching `CpuNode::Clone => QCLONE` in `cpu_handler.rs:73`).
- `sys/src/libstd_r9/examples/migd/src/vfs.rs:14`: Doc comment says opening `sessions/new` turns the fid into the session's `ctl` file, while `Node::NewSessionOpened` still reports `path() => 5` and `node_name => b"new"` on `stat()`.
- `sys/src/libstd_r9/examples/discover/src/lib.rs:1071`: Test assertion message `"the signed CRL reloads"` tests `reload_crl_bytes` on an unsigned zeroed 144-byte `R9CR` header (neither `discover::reload_crl_bytes` nor `migctl::read_revoked_serials` verifies the `SignedCrlHeader` Ed25519 signature).
