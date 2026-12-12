# r9-mkpaqfs

A pure-Rust, `#![forbid(unsafe_code)]` replacement for Harvey's host
`mkpaqfs` (`sys/src/cmd/paqfs/mkpaqfs.c`).  It writes the big-endian paqfs v1
format read by both `port/src/paqfs.rs` (the kernel `devroot` reader) and
`sys/src/libstd_r9/examples/paqfs` (the userspace 9P server).

```text
r9-mkpaqfs [-u] [-v] [-b blocksize] [-l label] [--mtime sec] -o output [root]
```

- `-b` accepts decimal, `0x` hex, leading-zero octal and a `k` suffix, as
  `mkpaqfs` does.  The range is 512..=65535: larger blocks switch to the
  big-form header and block magics, which the kernel reader rejects, so they
  are refused loudly instead of producing an unmountable image.
- `-u` writes every block uncompressed.  Without it each block is
  `DeflateEnc` when raw RFC 1951 deflate is smaller, exactly as `mkpaqfs`
  decides.
- `-l` sets the 31-byte header label (the root directory's basename by
  default), and `-v` traces entries to stderr.
- `-o` defaults to standard output, mirroring the donor.

## Determinism

`--mtime <epoch>` pins the header time and every directory entry's mtime.
Otherwise `KERNDATE` pins the header (the r9 gate seam), and
`SOURCE_DATE_EPOCH` pins the header and all entries; with neither, the header
uses the wall clock and entries keep their filesystem mtimes.  Entries are
walked in lexicographic byte order and qids are assigned in the donor's
post-order, so two runs over the same tree with the same pin produce
byte-identical archives (and the same SHA-256).

## No silent drops (`WINDOWS #64`)

Harvey's `mkpaqfs` warns and drops any file past the single-pointer ceiling
(`blocksize^2 / 4`, 4 MiB at the 4096-byte default), then exits 0.  This
writer refuses such a file *before writing any of its data*, names it on
stderr and exits non-zero.  It does the same for a directory that needs more
than `blocksize / 4` directory blocks.  The pointer format is single-level
(the readers only follow one level), so the fix is a loud refusal rather than
a multi-level layout they could not read.

## Tests

```sh
cargo test --manifest-path tools/r9-mkpaqfs/Cargo.toml
cargo clippy --manifest-path tools/r9-mkpaqfs/Cargo.toml --all-targets
```

The integration tests build a tree with nested and empty directories,
compressible and incompressible files, exact-block and multi-block files,
long names and executable modes; read the resulting image back through
`port::paqfs::PaqFs`, `examples/paqfs`'s `Archive` and its 9P `PaqFs`
handler; and compare every byte, mode, mtime, qid and listing.  They also pin
the trailer's SHA-1, the seed-0 Adler-32, the `-u`/`-l` flags, stdout output,
deterministic SHA-256 across runs, and the oversized-file/directory refusals.
