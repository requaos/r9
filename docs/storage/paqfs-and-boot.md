# PAQFS and early boot

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** PAQFS archives, the kernel's initrd root, `boot(8)` root selection, and the transition to a persistent Fossil root. Storage-engine details are in [Fossil and Venti](fossil-and-venti.md). Physical boot/install acceptance and the full large-store gates remain pending.

PAQFS is a compact, read-only boot filesystem. It gets the kernel and `boot(8)` far enough to mount either the PAQFS tree itself or a writable Fossil root. It is not a second mutable storage engine and does not use Venti scores.

The current implementation has two readers: the kernel's `no_std` small-form reader in [`port/src/paqfs.rs`](../../port/src/paqfs.rs), and the file-backed userspace reader and 9P server in [`examples/paqfs`](../../sys/src/libstd_r9/examples/paqfs/src/lib.rs). The pure-Rust writer is [`tools/r9-mkpaqfs`](../../tools/r9-mkpaqfs/src/main.rs).

## 1. PAQFS early boot versus a Fossil root

| Property | PAQFS early boot | Fossil persistent root |
|---|---|---|
| Purpose | Carry a small initrd and early binaries | Hold the installed, writable system |
| Mutation | Read-only; userspace mutations fail `read only file system` | Mutable copy-on-write trees |
| Identity | Archive offsets, qids, and SHA-1 trailer | BLAKE3 scores and Merkle roots |
| Compression | Per-block raw deflate or no encoding | Optional Zstd in Venti; current `fossilsrv`/`mkfossil` install no codec |
| Boot role | Kernel `devroot` and optional userspace `/root` | `boot(8)` starts `fossilsrv`, mounts `/root`, replaces `/` |
| Persistence | None beyond the immutable image | Data and optional `R9VIDX01` index devices survive reboot |

The branch below is a current-implementation diagram: both sides begin with the same read-only initrd, but only the Fossil side opens persistent data and index devices.

```mermaid
flowchart TD
    I["PAQFS initrd"] --> B{"boot(8) root token"}
    B -->|"default, paqfs, or embed"| P["paqfs -iv /rootfs.img"]
    B -->|"fossil!device[!index]"| F["fossilsrv --stdio"]
    P --> R["Read-only PAQFS root"]
    F --> D["Open R9VENTI1 and optional R9VIDX01"]
    D --> W["Writable persistent Fossil root"]
```

The choice is made by `boot(8)`, not by changing the PAQFS format. A Fossil boot still uses a small PAQFS initrd to carry `/boot/boot`, `/boot/fossilsrv`, and `/boot/paqfs`, but it does not mount that archive as the final root.

## 2. Archive format and readers

`r9-mkpaqfs` writes Harvey paqfs v1's big-endian small form. The archive has a 44-byte header, typed blocks with 12-byte headers, and a 28-byte trailer naming the root directory block and carrying SHA-1 over all preceding bytes.

```mermaid
flowchart LR
    T["Stage tree"] --> W["r9-mkpaqfs"]
    W --> H["Header: magic, v1, blocksize, time, label"]
    H --> D["Dir blocks: PaqDir records"]
    H --> P["Pointer blocks: big-endian u32 offsets"]
    H --> F["Data blocks: file bytes"]
    D --> B["Block header: stored size, type, encoding, seed-0 Adler-32"]
    P --> B
    F --> B
    B --> Z["Trailer: root offset + SHA-1"]
```

Each block is either uncompressed or raw RFC 1951 deflate, chosen when deflate is smaller. The Adler-32 is Harvey's seed-0 variant over the full decoded block payload, not the RFC 1950 seed-1 form. Directory strings and all archive integers are big-endian; this is distinct from little-endian `stat(5)` wire fields.

The writer defaults to 4 KiB blocks and accepts 512 through 65,535 bytes. Larger blocks require the big-form header, which the kernel reader rejects. The userspace reader accepts both small and big forms up to 512 KiB and reads file-backed blocks on demand rather than resident-loading the whole archive.

The kernel validates header/trailer layout and each block's magic, bounds, type, encoding, decoded length, and Adler-32. It does not verify the trailer SHA-1; userspace `paqfs -v` does. See [`tools/r9-mkpaqfs/src/writer.rs`](../../tools/r9-mkpaqfs/src/writer.rs), [`port/src/paqfs.rs`](../../port/src/paqfs.rs), and [`examples/paqfs/src/image.rs`](../../sys/src/libstd_r9/examples/paqfs/src/image.rs).

## 3. The kernel's two views of one initrd

Before userspace exists, the kernel mounts the initrd as `devroot`. It walks PAQFS entries to exec `/boot/boot`. The same image is also exposed as the synthetic read-only `/rootfs.img` node so the userspace PAQFS server can read the raw archive. An archive containing its own root-level `rootfs.img` entry is rejected to prevent either view shadowing the other.

```mermaid
flowchart TD
    M["Loader module: PAQFS initrd"] --> K["Kernel devroot"]
    K --> E["Walked tree: exec /boot/boot"]
    K --> R["Synthetic raw node: /rootfs.img"]
    E --> B["boot(8)"]
    R --> B
    B --> P["Spawn /boot/paqfs -iv /rootfs.img"]
    P --> Q["9P2000 over pipe"]
    Q --> N["Mount /root and post /srv/boot"]
```

Arrows run from the one immutable image to its two consumers. The walked tree supplies early exec bytes; the raw node supplies the userspace server's archive bytes. See [`port/src/devroot.rs`](../../port/src/devroot.rs).

PAQFS-backed executables can demand-page directly from the image in trap context. Mounted 9P executables use staged or chunked kernel-owned bytes instead: a page fault cannot block on a userspace 9P server. This is why the early PAQFS path and the later mounted-root path have different exec backing modes in [`aarch64/src/proc.rs`](../../aarch64/src/proc.rs) and [`x86_64/src/proc.rs`](../../x86_64/src/proc.rs).

## 4. `boot(8)` forms and root selection

The exact command surface is:

```text
boot [-kmf] [method[!rootspec]]
```

`-m` adds `-m` to init's arguments. `-k` and `-f` are accepted compatibility flags with no additional effect in the current implementation. The root operand is examined before `#e/bootargs`; if neither contains a valid `fossil!` token, the method is PAQFS. Thus the default, `paqfs`, and `embed` all take the existing PAQFS path. A separate `net` root method is not implemented in `boot(8)`: such a token also falls back to PAQFS.

| Form | Current behavior |
|---|---|
| `boot` | Mount `/rootfs.img` through `/boot/paqfs -iv`, bind `/root` after `/`, and bind it on `/tmp` |
| `boot paqfs` or `boot embed` | Same PAQFS path |
| `boot 'fossil!#S/sdF0/data'` | Start `fossilsrv --dev #S/sdF0/data --budget <MiB> --stdio` |
| `boot 'fossil!#S/sdF0/data!#S/sdF1/data'` | Also pass `--index #S/sdF1/data` |
| `#e/fossilbudget` | MiB string passed to `--budget`; default `64` |
| `#e/init` | Replace the derived init command and arguments |
| `c` or `cpu` as the method operand, or `-c`, `c`, or `cpu` in `#e/bootargs` | Select `/<objtype>/init -c`; otherwise `/<objtype>/init -t` |

The quotes around a Fossil form are shell protection for `!`; they are not part of the device string. Empty device or index components are invalid and cause fallback to PAQFS rather than a partial Fossil mount. Only `-k`, `-m`, and `-f` are command options, so bare `boot -c` is rejected; use `boot c`, `boot cpu`, or `boot -- -c`, or put `-c` in `#e/bootargs`. See [`boot/src/lib.rs`](../../sys/src/libstd_r9/examples/boot/src/lib.rs).

### 4.1 PAQFS as the final root

The following is the current default sequence. Time and swap failures are warnings; failure to mount, bind, start ramfs, or exec stops the boot.

```mermaid
sequenceDiagram
    participant K as Kernel devroot
    participant B as boot(8)
    participant P as paqfs server
    participant I as init and ramfs
    K->>B: exec /boot/boot
    B->>B: bind #c, #e, #s into namespace
    B->>P: /boot/paqfs -iv /rootfs.img over pipe
    P-->>B: 9P2000 root, post /srv/boot, mount /root
    B->>B: bind /root after /, bind /root on /tmp
    B->>I: start swap if available, start ramfs -S tmp -m /tmp
    B->>I: exec /<objtype>/init -t or -c [-m]
```

The final `/tmp` is an explicit ramfs overlay even though the PAQFS root is read-only. The initial `/root` bind uses after/create rather than Fossil's replace/create. See [`boot/src/lib.rs`](../../sys/src/libstd_r9/examples/boot/src/lib.rs).

### 4.2 Fossil as the final root

The minimal `boot-fossil` manifests carry only the three boot programs and mount-point directories—no init or rc. The operating system must come from the Fossil image.

```mermaid
sequenceDiagram
    participant K as PAQFS initrd
    participant B as boot(8)
    participant F as fossilsrv --stdio
    participant D as #S data and optional index
    participant I as Fossil /objtype/init
    K->>B: exec /boot/boot
    B->>B: bind #S after /dev
    B->>F: spawn with --dev, --budget, --stdio [and --index]
    F->>D: open R9VENTI1 [and R9VIDX01], replay tail
    F-->>B: 9P2000 root, post /srv/boot, mount /root
    B->>B: replace / with /root, rebind #s on /srv
    B->>B: bind /root/tmp on /tmp, falling back to /root
    B->>I: start ramfs on /tmp, exec init from Fossil
```

This path does not call `mount_bootfs`, so the console marker is `fossil...version...`, not `paqfs...version...`. The root replacement hides the original `/srv` union, so `boot` rebinds `#s`. The persistent-root gates assert that no `paqfs...` marker appears. See [`boot/src/lib.rs`](../../sys/src/libstd_r9/examples/boot/src/lib.rs) and the minimal manifests for [`arm64`](../../xtask/manifests/arm64/boot-fossil.toml) and [`amd64`](../../xtask/manifests/amd64/boot-fossil.toml).

## 5. Building and serving PAQFS images

### 5.1 `r9-mkpaqfs`

The exact writer surface is:

```text
r9-mkpaqfs [-u] [-v] [-b blocksize] [-l label] [--mtime sec] -o output [root]
```

`-u` disables compression, `-v` traces entries, and `-b` accepts decimal, hexadecimal, octal, and a `k` suffix. The root defaults to `.`. Despite `-o` appearing in the usage line, the parser permits its omission and writes the archive to standard output. `-h` and `--help` print usage.

Timestamp precedence is exact:

- header time: `--mtime`, then `KERNDATE`, then `SOURCE_DATE_EPOCH`, then wall clock;
- entry mtimes: `--mtime`, then `SOURCE_DATE_EPOCH`, then each file's mtime.

For example:

```sh
cargo build --manifest-path tools/r9-mkpaqfs/Cargo.toml
tools/r9-mkpaqfs/target/debug/r9-mkpaqfs \
  -b 4k --mtime 1700000000 -o bootfs.paq /path/to/stage
```

Identical inputs and pinned timestamps produce byte-identical archives. See [`tools/r9-mkpaqfs/src/main.rs`](../../tools/r9-mkpaqfs/src/main.rs).

### 5.2 `paqfs`

The exact server surface is:

```text
paqfs [-disvq] [-c cachesize] [-M mesgsize] [-m mtpt]
      [-s [srvname]] archive.paq
```

Current behavior is:

- `-i` serves 9P2000 on standard input/output;
- `-s` posts a service, default `paqfs`, or accepts a following name; `-S name` requires the name;
- `-m` selects the mount point, default `/n/paq`; `-p` posts and mounts;
- `-v` verifies the trailer SHA-1, `-d` traces, and `-q` is accepted without an archive banner;
- `-a` is accepted for donor compatibility; `-c` and `-M` require values but do not change server behavior;
- with neither stdio, post, nor mount options, the default is to mount at `/n/paq`.

The boot path deliberately uses only `-iv /rootfs.img`, keeping protocol bytes on the pipe and verification on the archive. See [`paqfs/src/main.rs`](../../sys/src/libstd_r9/examples/paqfs/src/main.rs).

### 5.3 Image assembler forms

`xtask` resolves the pure-Rust writer automatically; `--mkpaqfs <path>` overrides it. The relevant current forms are:

```text
cargo xtask initrd [--arch <arch>] [--config <name>] [--mkpaqfs <path>] [--verbose]
cargo xtask image --arch <arch> [--image <name>] [--mkpaqfs <path>] [--verbose]
```

Architecture selectors are `aarch64`, `x86-64`, and `riscv64`. The `boot-fossil` image exists only in the `arm64` and `amd64` manifest directories, so its forms are:

```sh
cargo xtask image --arch aarch64 --image boot-fossil
cargo xtask image --arch x86-64 --image boot-fossil
```

See [`xtask/src/main.rs`](../../xtask/src/main.rs) and [`xtask/src/mkpaqfs.rs`](../../xtask/src/mkpaqfs.rs).

## 6. From configuration to a persistent root

`r9Image` publishes the package closure, stages the base tree and configuration, runs host `r9-rebuild install`, and packs the result with `mkfossil --verify`. A missing package blob fails the build rather than becoming a boot-time surprise.

```mermaid
flowchart TD
    N["Node configuration + base manifest"] --> P["pkg-publish: signed index + score-named blobs"]
    P --> S["Stage /cfg/r9, package store, base tree"]
    S --> R{"bootstrap?"}
    R -->|"false"| H["r9-rebuild install into shipped stage: gen-0001 present"]
    R -->|"true"| V["Validate install in scratch; ship no current generation"]
    H --> M["mkfossil --verify root.img [+ index.img]"]
    V --> M
    M --> Q["QEMU or target disk: #S/sdF0/data [+ #S/sdF1/data]"]
    Q --> B["boot fossil!device[!index]"]
    V -. "first boot" .-> G["r9-bootstrap runs r9-rebuild install --yes"]
    H --> A["boot-activate current generation"]
    G --> A
```

The relevant exact host forms are:

```text
mkfossil --from <stage_dir> --out <fossil.img> --size-mib <N> [--index-out <isect.img> --index-mib <M>] [--budget-mib <B>] [--verify]
r9-rebuild install [--config <path>] [--root <dir>] [--generations <n>] [--yes] [--arch <arch>]
```

The Nix options map directly onto this path:

- `boot.root.method`: `fossil`, `paqfs`, or schema-level `net`;
- `boot.root.device` and optional `boot.root.indexDevice`;
- `boot.root.budgetMiB`, default 64;
- `boot.initrd.profile`: `local`, `net`, or `install`, with an explicit package list available;
- `boot.loader.firmware`: `bios`, `uefi`, `virt`, or `opensbi`.

A Fossil root requires a device directly or through `services.fossil.partition`. Generated `plan9.ini` uses `bootargs=fossil!<device>[!<index>]` and `fossilbudget=<MiB>`. The schema's `net` choice must not be confused with a distinct `boot(8)` network-root implementation, which is absent as noted in §4. See [`nix/modules/r9/boot-storage.nix`](../../nix/modules/r9/boot-storage.nix), [`r9-rebuild/src/generation.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/generation.rs), and [`nix/launch/image.nix`](../../nix/launch/image.nix).

## 7. Reboot, recovery, and generation activation

A host-realized image already has `/cfg/r9/current`; a bootstrap image installs on first boot through `/rc/bin/r9-bootstrap`. Activation then runs from init's rc round, not inside the bootstrap script, because init creates a fresh namespace.

```mermaid
flowchart TD
    W["Boot 1: writes and snapshot"] --> K["Hard kill without a clean index watermark"]
    K --> R["Boot 2: open data + index"]
    R --> T["Replay only indexed_next_block..next_block"]
    T --> C["Verify persisted files; continue writes"]
    C --> A["r9-rebuild boot-activate binds current generation"]
    A --> S["Resident supervisor at /srv/r9-sup.ctl"]
```

The two-boot Fossil gates check disk-index mode, first-boot `replay=0`, a small nonzero tail on boot 2, bit-exact burst and tail files, and a successful subsequent write. Package-switch gates separately exercise realization and rollback. These are standalone QEMU results, not minimega or physical evidence. See [`gates/nix/fossil-root-a64.nix`](../../gates/nix/fossil-root-a64.nix), [`gates/nix/fossil-root-x64.nix`](../../gates/nix/fossil-root-x64.nix), and [`gates/nix/fossil-root-uefi-x64.nix`](../../gates/nix/fossil-root-uefi-x64.nix).

## 8. Retention and image history

PAQFS itself has **no retention policy**: it is an immutable archive, not a snapshotting filesystem. Replacing a boot image does not create a snapshot row or preserve an earlier PAQFS image. Image retention and rollback belong to the generation and release processes.

A persistent Fossil root has two independent retention mechanisms:

- `Fs::commit` applies the default seven-daily/four-weekly/latest snapshot policy and advances `aux_root`. GC then retains only blocks reachable from the live root, current table, and retained snapshot roots. See [Fossil and Venti: Retention policy](fossil-and-venti.md#retention-policy).
- `r9-rebuild` retains its newest configured generations plus protected generations and `gen-0000`. Pruning an old generation directory does not run Fossil GC, and `gc-roots.scores` is not an additional `fossilsrv` GC-root source.

The boot menu has a much narrower recovery mechanism: rewriting `plan9.ini` preserves the previous complete menu as `plan9.old`. This is one menu backup, not a snapshot of the root filesystem or a second bootable generation. Factory reset is not a retention operation; after erasure, the old installation is not a rollback target and `gen-0000` is the supported recovery path.

## 9. Evidence and pending gates

| Area | Implementation | Host evidence | QEMU evidence | minimega | Physical | Remaining work |
|---|---|---|---|---|---|---|
| PAQFS writer/readers | Current | `r9-mkpaqfs` reproducible tests and `paqfs` protocol tests pass; interop compile boundary below; kernel fixture and malformed-image tests | Early boot exercised on aarch64 and x86_64; RISC-V `virt` control boots also recorded | None claimed | None claimed | No physical PAQFS boot claim |
| `boot(8)` sequencing and PAQFS root form | Current | Mock `BootOps` sequence, argument, environment, and init-selection tests | PAQFS initrds are exercised in the aarch64/x86_64 boot chains; the named `boot-r9` gates land on Fossil, not a separate final-PAQFS acceptance claim | None claimed | None claimed | Do not infer a distinct final-PAQFS system gate |
| Fossil root handoff | Current | Fossil boot-token and budget tests; `mkfossil` verification | aarch64, x86_64 BIOS, and x86_64 OVMF two-boot gates, each with two recorded passes | None claimed | None claimed | Physical disk installation, reboot, and recovery |
| RISC-V early boot | Current | Kernel/userland and image-build tests | `virt` OpenSBI smoke and PAQFS/devroot control runs | None claimed | **RV2 serial, SD, `#S`, installer apply, and two consecutive board-boot acceptance not observed** | Firmware packaging and physical RV2 acceptance |
| Large-store storage | Engine is 64-bit | Sparse 300 TiB geometry and recorded host read-back tests | Manual x86_64 probe passed `mount 64` and `names 64`; full `scale 64` and `dirs 64` not complete | None claimed | No capable physical venue claimed | STOR-09/11/12 and SCALE-03 remain open |

Recorded Fossil-root QEMU evidence and the manual scale probe are itemized in [`docs/r9-x64-gate-venues.md`](../r9-x64-gate-venues.md). RISC-V control evidence and its physical boundary are itemized in [`docs/orangepi-rv2-storage-installer/EXECUTION.md`](../orangepi-rv2-storage-installer/EXECUTION.md). The full 300 TiB guest gate is manual-only; a fixture transcript such as `gates/x86_64/venti-scale-r9.selftest.txt` is a driver oracle, not a live-pass capture.

Focused host checks are:

```sh
cargo test --manifest-path tools/r9-mkpaqfs/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/paqfs/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/boot/Cargo.toml
cargo test --manifest-path tools/mkfossil/Cargo.toml
```

At this baseline, the `paqfs`, `boot`, `mkfossil`, and `r9-mkpaqfs --test reproducible` checks pass locally. The unfiltered `r9-mkpaqfs` crate test is **not** green: `tests/interop.rs` currently fails to compile with fourteen `E0308` mismatches between `Fid<Aux>` and `Fid<u32>`. This compile failure does not negate the passing reproducible tests, but it must not be recorded as a full-suite pass.

No physical board, minimega, full large-store guest, or performance claim follows from these checks alone.
