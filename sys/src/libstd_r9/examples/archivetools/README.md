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
| `gzip`, `gunzip` | RFC 1952 over RFC 1951 | `miniz_oxide` raw DEFLATE, our CRC-32, header/extra/name/comment/header-CRC parsing, multi-member streams |
| `bzip2`, `bunzip2` | bzip2 | pure Rust: RLE1, suffix-array BWT, MTF, RUNA/RUNB runs, delta-coded canonical Huffman tables, block and stream CRCs. Decoder accepts files from libbzip2; encoder output is accepted by bzip2. |
| `lzip` | lzip/LZMA1 | pure Rust range coder and the whole LZMA1 symbol set for decoding (literals, matched literals, matches, repeated matches, end marker); the encoder writes literal-only members. Both directions are checked against Python's raw LZMA1. |
| `compress`, `uncompress` | ncompress `.Z` | block-mode LZW with ncompress's exact code-width transitions; streams interoperate with `compress(1)`. |

## Archives

- `tar` — POSIX ustar; PAX `path`/`linkpath`/`mtime` records on write and
  read, GNU long-name blocks on read. Plan 9 flags `c`, `x`, `t`, `v`,
  `f`, `z`, `k`, `p`.
- `tarsplit` — cuts a volume into whole independent tar archives under a
  size.
- `vac`, `unvac`, `vacfs` — packs a tree into r9 Venti blocks (BLAKE3
  scores, `Data`/`Pointer`/`Dir` tag types) and prints the 32-byte root
  score; `unvac` restores it byte for byte; `vacfs` serves it read-only
  over 9P2000. The CLI's `-f` names a Venti image; `vac` formats a 64 MiB
  one when it does not exist.
- `tarfs`, `zipfs`, `cpiofs`, `v6fs`, `v10fs`, `32vfs`, `tpfs`, `tapfs` —
  read-only 9P servers over archives. `zip`/`cpio` support stored and
  deflated members and newc/odc cpio. `v6`/`v10`/`32v` read the classic
  Unix file systems (direct and single-indirect blocks). `tpfs`/`tapfs`
  are the tar-backed names Harvey's `tapefs` gives its two tape layouts.

The block layouts and the `vac` directory/pointer encoding are documented
in the module headers (`vac.rs`, `archivefs.rs`, `oldfs.rs`).

## Limitations, named

- The bzip2 encoder writes one fixed complete Huffman table pair rather
  than optimizing tables; streams are valid, just larger than libbzip2's.
- The lzip encoder does not search for matches (literal-only members).
- `v10fs`/`32vfs` do not follow double/triple indirect blocks or device
  nodes; such entries are skipped or read as zero.
- `vacfs` serves read-only trees by design.
