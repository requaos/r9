# archivetools

Harvey's compression, archive and archive-filesystem tools as one
`#![forbid(unsafe_code)]` Rust binary, built with `libstd_r9`:

```text
cargo xtask std --arch aarch64 --program archivetools
cargo xtask std --arch x86-64  --program archivetools
```

Run it as the tool name (`gzip`, `tar`, `vacfs`, …) or as
`archivetools <tool> …`; `-l` lists every name.

## Codecs

| Tool | Format | Implementation |
|---|---|---|
| `gzip`, `gunzip` | RFC 1952 over RFC 1951 | `flate2` with its `rust_backend` (`miniz_oxide`) and `crc32fast`; header/extra/name/comment/header-CRC parsing and multi-member streams stay here |
| `bzip2`, `bunzip2` | bzip2 | the `bzip2` crate over `libbz2-rs-sys`, the pure-Rust libbzip2 translation (no C `bzip2-sys`) |
| `lzip` | lzip/LZMA1 | `lzma-rust2` (`encoder` + `lzip`, `no_std` + `alloc`), a 1 MiB dictionary, and the member CRC-32/size trailer |
| `compress`, `uncompress` | ncompress `.Z` | `oxiarc-lzw`'s `z` module, block-mode LZW with ncompress's code-width transitions. (`weezl` is GIF/TIFF LZW only and cannot read or write `compress(1)` streams.) |

## Archives

- `tar` — POSIX ustar; PAX `path`/`linkpath`/`mtime` records on write and
  read, GNU long-name blocks on read. Plan 9 flags `c`, `x`, `t`, `v`,
  `f`, `z`, `k`, `p`. The reader/writer stays hand-written: the `tar`
  crate depends unconditionally on `filetime`, whose non-Windows
  implementation needs `libc` and `std::os::unix`; `target_os = "r9"` has
  neither.
- `tarsplit` — cuts a volume into whole independent tar archives under a
  size.
- `vac`, `unvac`, `vacfs` — packs a tree into r9 Venti blocks (BLAKE3
  scores, `Data`/`Pointer`/`Dir` tag types) and prints the 32-byte root
  score; `unvac` restores it byte for byte; `vacfs` serves it read-only
  over 9P2000. The CLI's `-f` names a Venti image; `vac` formats a 64 MiB
  one when it does not exist.
- `tarfs`, `zipfs`, `cpiofs`, `v6fs`, `v10fs`, `32vfs`, `tpfs`, `tapfs` —
  read-only 9P servers over archives. `zipfs` uses the `zip` crate (stored,
  deflated and ZIP64 members, CRCs checked); `cpio` supports newc/odc;
  `v6`/`v10`/`32v` read the classic Unix file systems (direct and
  single-indirect blocks). `tpfs`/`tapfs` are the tar-backed names
  Harvey's `tapefs` gives its two tape layouts.

The block layouts and the `vac` directory/pointer encoding are documented
in the module headers (`vac.rs`, `archivefs.rs`, `oldfs.rs`).

## Limitations, named

- `v10fs`/`32vfs` do not follow double/triple indirect blocks or device
  nodes; such entries are skipped or read as zero.
- `vacfs` serves read-only trees by design.
