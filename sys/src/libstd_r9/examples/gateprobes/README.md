# `gateprobes` — the Harvey kernel/gate probes as one Rust binary

A standalone `libstd_r9` workspace.  It answers to each probe's own name
(`/bin/tcpecho`) and to `gateprobes <probe> …`; `gateprobes -l` lists the
twenty-four names.  The staged H-prefixed names (`hauthprobe`,
`hsvctcpecho`, `hdisktest`, `htdraw`) answer to their probes too.  The
stdout markers are the Harvey C probes' own, so the existing
`gates/**/*.expect` scripts keep their anchors.

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/gateprobes/Cargo.toml
cargo clippy --manifest-path sys/src/libstd_r9/examples/gateprobes/Cargo.toml --all-targets
cargo xtask std --arch aarch64 --program gateprobes
cargo xtask std --arch x86-64 --program gateprobes
```

## Probes

| Probe | Marker |
|---|---|
| `hello` | `hello aarch64 harvey` / `hello amd64 harvey` |
| `stacksmoke` | `stacksmoke: depth 64 ok, checksum 2088960` |
| `smokefork` | `smokefork: fd ok`, `smokefork: child running`, `smokefork: await: kid` |
| `smokenote` | `smokenote: got note …`, `smokenote: resumed` |
| `smokesleep` | `smokesleep: got note alarm`, `smokesleep: interrupted` |
| `forkstress` | `forkstress: start N forks …`, `forkstress: ok N forks` |
| `brkprobe` | `brkprobe: phase lone ok 8388608 …`, `brkprobe: ok 8388608` |
| `cexecprobe` | `cexecprobe: ok` / `cexecprobe: create ok` |
| `rcloseprobe` | `rcloseprobe: ok` |
| `rfdprobe` | `rfdprobe: ok` / `rfdprobe: share ok` |
| `churncats` | `churn: BEFORE`, `churn: AFTER`, `churn: CATS-DONE 1400` |
| `churnmark` | `churnmark: ready` |
| `churnsem` | `churngate: semgen 4 contenders done` |
| `randread` | `random: READS-OK`, the five `cap:` lines, `substrate: DONE` |
| `tcpecho` | `tcpecho: announced`, `tcpecho: conn` |
| `svctcpecho` | `connected` (`-c`), or the first answer line |
| `tcpblast` | `tcpblast: round N ok`, `tcpblast: done N rounds` |
| `netblast` | `netblast: sent N frames` |
| `sslprobe` | `sslprobe: ok roundtrip`, `sslprobe: ok mount` |
| `cpuprobe` | `cpuprobe: ok stat` / `cpuprobe: ok cap` |
| `authprobe` | `authprobe: SPEAKSFOR-OK <speaker> for <user>` / `…-DENIED <user>` |
| `fpprobe` | `fpprobe: ok` / `fpprobe: FAIL <legs>` |
| `disktest` | `<c> <h> <s> from guess` (libdisk's plain-file guess) |
| `tdraw` | `<n>n` — libdraw's `%dn`, no trailing newline |

## The one unsafe module

`src/lib.rs` and every probe module say `#![forbid(unsafe_code)]`.
`src/arch_probe.rs`, in the binary crate, is the only exemption: `fpprobe`
must read and write the FP/SIMD register file (`fxsave64`/`fxrstor64`, or
`stp`/`ldp q…` plus `FPCR`/`FPSR`) and a safe program cannot observe those
registers.  It implements the safe `FpBackend` trait; every unsafe block
carries a `// SAFETY:` reason and clippy's
`undocumented_unsafe_blocks = "deny"` holds it.

The probe bodies use ordinary safe `std`.  Where the old C probe used a
kernel primitive `std` does not expose (`sbrk`, `semacquire`, `pushssl`),
the port keeps the probe's marker and exercises the same property through
`std`'s allocator, threads, pipes and a `ramfs -i` mount.
