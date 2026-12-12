# fstools

Harvey's disk, file-system and replication tools as one
`#![forbid(unsafe_code)]` Rust binary, built with `libstd_r9`:

```text
cargo xtask std --arch aarch64 --program fstools
cargo xtask std --arch x86-64  --program fstools
```

Run it as the tool name (`dossrv`, `fdisk`, `mk9660`, …) or as
`fstools <tool> …`; `-l` lists every name.

## Disk and media

| Tool | What it does |
|---|---|
| `fdisk` | reads/writes MBR tables; `-g` reads and writes GPT (protective MBR, primary and backup headers, CRC-checked). |
| `mbr` | the MBR view of `fdisk`. |
| `prep` | reads/writes the Plan 9 text partition table in sector 1 (`part name start end`), `-d` writes a default layout, `-a` adds a partition. |
| `partfs` | a 9P server over a backing image: a `ctl` table and one directory per partition with a bounded `data` file. Writes past a partition's end are refused. |
| `format` | formats FAT12, FAT16 or FAT32 images with `fatfs::format_volume`. |
| `mkfs`, `mkext`, `exsort` | the mkfs archive format (header line then raw data), extraction, and path sorting; `mkfs -p proto -r root` reads the documented `dir`/`file` proto subset. |
| `mk9660`, `dump9660` | ISO 9660 images with primary volume descriptor, both path tables, Rock Ridge `NM`/`PX`, and a reader for the same. |

## File systems as 9P servers

- `9660srv` — ISO 9660 read-only, Rock Ridge names and modes.
- `dossrv` — FAT12/16/32 read/write through `fatfs`: cluster chains,
  directory entries and long names are the crate's; walks, creates, reads,
  writes and removes are path-addressed in the 9P handler.
- `ext2srv` — ext2 read/write with a one-group formatter; direct and
  single-indirect blocks, 128-byte inodes.
- `srvfs` — exports a host directory read/write, confined to the root.
- `wikifs` — wiki pages with immutable revisions (page files plus
  `_history/<page>/<n>`), written through 9P.
- `archfs` — mounts a tar or zip archive by sniffing its magic.
- `cdfs` — an alias for `9660srv`'s ISO reader.
- `pipefile` — a filter: standard input through a command to standard
  output; `-i` serves a 9P file whose writes are piped through the command
  and whose reads return its output.

All of them serve 9P2000 on the standard streams; the kernel side mounts
that channel as usual.

## Replica

`updatedb` records a tree's path, CRC-32, mode, mtime and size;
`applychanges` copies the difference between a tree and a database;
`applylog` applies an add/modify/delete log; `compactdb` keeps one sorted
line per path. The line and log formats are documented in `replica.rs`.

## Deliberate stubs

These protocols need a service outside this wave and are refused by name
with an explanation, never silently shimmed: `cfs`, `cifs`, `aquarela`,
`cwfs`, `fscfs`, `ramcfs`, `ratfs`, `srvold9p`, `9nfs`, `nfs`. `cdfs` is
real (ISO 9660). The module `stub.rs` is the single place they are named.

## Limitations, named

- `fatfs`'s `no_std` path needs the unmaintained `core_io` crate and its
  build script; r9 builds it with `std` (plus `alloc` for long names),
  which is still pure Rust and adds no libc.
- The ext2 backend is one block group, 1 KiB blocks, and refuses a file
  that needs a double-indirect block or a directory larger than one block.
- ISO 9660 multi-extent files, Joliet and non-Rock-Ridge long names are
  not ported; the builder always writes Rock Ridge.
- `history` reads a host `/dump` tree; mounting it can go through `srvfs`.
