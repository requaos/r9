# Phase 13: the compression decision (plan 13-05, task 1)

**Status:** **decided** — the owner chose `pure-rust-zstd`, pinned as
`structured-zstd 0.4.4` (2026-12-12).  The dependency is added, probed and
recorded below; the licensing obligation is D-23.
**Date:** 2026-12-12. **Toolchain:** the repo's pin, `nightly-2026-01-30`
(rustc 1.95.0-nightly (842bd5be2 2026-01-29), cargo 1.95.0-nightly
(efcd9f586 2026-01-23), from nix `rust-default-1.95.0-nightly-2026-01-30`).
**Scope:** Task 1 was the survey and this record, with `venti/Cargo.toml`,
`Cargo.lock`, every source file, `port/` and the arch trees untouched and
every probe in a scratch workspace outside the repo.  The owner's decision
below then added the dependency in Task 2; §5's exact line is now in
`venti/Cargo.toml` and the lock.

## The owner's directive, quoted

> The owner's directive for this run: do not silently pick a C-binding crate;
> either find a pure-Rust no_std-capable encoder/decoder (or an in-tree
> minimal codec) or put the dependency choice to the owner. Until then the
> store supports `COMPRESS_NONE` and the `compression_algo` field; dedup and
> score tests must not depend on a compressor.

## The owner's decision, quoted

Answered at the checkpoint on 2026-12-12:

> The owner has decided: **option `pure-rust-zstd`**, pinning
> **`structured-zstd = "=0.4.4"`** with `default-features = false,
> features = ["kernel-scalar"]`.

The same word adds a licensing condition, verbatim:

> whenever you ship binaries/images (or vendor the crate), you must include:
> A copy of the Apache-2.0 license text, and the contents of structured-zstd's
> NOTICE file (e.g., in a NOTICE or THIRD_PARTY_LICENSES file shipped with
> releases).

The published `structured-zstd 0.4.4` package has **no NOTICE file**; the
package was searched and the fact (and the crate's licence metadata,
`license = "Apache-2.0"`) is recorded verbatim in the root
`THIRD_PARTY_LICENSES.md`, per the owner's fallback.  The obligation itself
is **D-23** in `13-CONTEXT.md`.

### Package-legitimacy record (T-13-15)

| Field | Value |
|---|---|
| Name | `structured-zstd` |
| Version | `0.4.4`, pinned exact (`=0.4.4`) |
| Licence | Apache-2.0 (package `LICENSE`, 202 lines; metadata `license = "Apache-2.0"`) |
| NOTICE | none in the published package (recorded in `THIRD_PARTY_LICENSES.md`) |
| `no_std` status | `#![no_std]`; built with `default-features = false, features = ["kernel-scalar"]` (the crate refuses its SIMD tiers on soft-float x86) |
| Mandatory dependencies | **none** (zero) |
| Build script | **none** (`build = false`; no `build.rs`, no C toolchain, no FFI) |
| Repository | https://github.com/structured-world/structured-zstd — created 2026-03-25, pushed 2026-12-11, 18★/3 forks, 3 releases, active |
| Downloads | 138,857 total / 114,567 recent at the survey (crates.io, 2026-12-12) |
| Package checksum | `5541de742174ab5d5309a27acc720e231c4194ebb4a83e3671aaeb8736caad06` |
| Probe (pinned nightly-2026-01-30) | `cargo build … -Z build-std=core,alloc` **ok** for `lib/x86_64-unknown-none-elf.json` and `lib/aarch64-unknown-none-elf.json`; 8.49 MB release rlib |
| Owner's word | `pure-rust-zstd`, 2026-12-12 (quoted above) |
| Verdict | **OK — installed**, behind `compress::Compressor`, with D-23's licence file |

## What the requirement asks

**STOR-04** (REQUIREMENTS.md:192): "Compression is two-tier Zstd: level 3 in
flight and in the background; `COMPRESS_NONE` when `compressed_size >=
original_size`; decompression scratch sized from `original_size`; re-encoding
to Zstd 9-15 only during consolidation of arenas below 40% occupancy
(IG-S03)."

13-02 already shipped the seam, the 64-byte tag and its `compression_algo`
byte (`None = 0`, `Zstd = 1`, `Lz4 = 2` reserved). This plan is where the
byte acquires a codec — or is recorded as still meaning `COMPRESS_NONE`.

**The plan's working assumption is refuted by this survey.** 13-05's
checkpoint context says "no pure-Rust no_std Zstd encoder may exist at the
pinned toolchain". It does: two independent pure-Rust, no_std-capable Zstd
encoders build for *both* none-elf targets on the pinned toolchain (§6). The
owner's options are therefore real, not a choice forced by scarcity.

## How the survey was run

- **Network was available** (this is recorded because the task says to say so
  if it is not): `crates.io` API with a User-Agent 200, `index.crates.io`
  200, `static.crates.io` 200, `docs.rs` 200.
- Discovery: the crates.io search API for `zstd`, `ruzstd`, `zzstd`,
  `zstd encoder` and `lz4`; then `cargo info` for the shortlist, inside
  `nix develop`.
- Source inspection: each candidate's published `.crate` tarball from
  `static.crates.io`, read for `#![no_std]`, `[features]`, the real encoder
  (not a stub), `unsafe`, `build.rs`, dependency set and its own tests.
- Build probe: a scratch workspace outside the repo, one member per
  candidate, exercised the encoder **and** decoder through a `#![no_std]`
  `extern crate alloc` shim, then
  `cargo build -p probe-<name> --target lib/<triple>.json -Z build-std=core,alloc`
  for `lib/x86_64-unknown-none-elf.json` (soft-float: `-mmx,-sse`) and
  `lib/aarch64-unknown-none-elf.json` (soft-float, no NEON).
- Host measurement: a release-mode host run over four 64 KiB block classes
  (zero, repeated text, sparse struct-like, incompressible SplitMix64 noise),
  comparing the three codecs and the in-tree 4 KiB LZ4 in a 16-page framing.
  Each codec's output was decoded back and asserted equal; zstd-rs and
  structured-zstd additionally **cross-decoded each other's level-3 frames**,
  which passed.

## 1. The comparison table

| Candidate | Version | License | `no_std` | Encoder real? | Level 3 | Mandatory deps | `unsafe` | `build.rs` | Downloads (total / recent) | Repo evidence | Verdict |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `structured-zstd` | 0.4.4 (2026-11-24) | Apache-2.0 | yes — `#![no_std]`, `default-features = false, features = ["kernel-scalar"]` | yes — frame/streaming encoder, levels 1-22 + named presets | yes — `CompressionLevel::Level(3)`, and the numeric ladder runs to 22 | none (zero) | 98 source files contain `unsafe` (SIMD tiers, unaligned histogram reads, entropy tables); not `forbid(unsafe_code)` | none | 138,857 / 114,567 | created 2026-03-25, pushed 2026-12-11, 18★/3 forks, 3 releases, active | **viable — recommended pin** |
| `zstd-rs` | 0.1.0 (2026-09-28) | MIT OR Apache-2.0 | yes — unconditional `#![no_std]`, `extern crate alloc` | yes — fast/dfast/greedy/lazy/lazy2/hc/opt matchers, levels -7..22 | yes — `CompressionConfig::DEFAULT` is level 3 | none (zero) | `#![forbid(unsafe_code)]` — none in `src` | none | 51,260 / 51,260 | crate and repo both created 2026-09-28; 10 commits, all that day; one release; 0★/0 forks; no activity since | **viable technically; package-legitimacy `[SUS]` — owner's word required** |
| `ruzstd` | 0.9.1 (2026-10-11) | MIT | yes — `#![no_std]`, `default-features = false` | **no** — only `Uncompressed` and `Fastest`; `Default`, `Better`, `Best` are marked `UNIMPLEMENTED` in `encoding/mod.rs` | **no** — level 3 is an unimplemented variant | none (`twox-hash` only behind `hash`, `fastrand` only behind `dict_builder`) | 40 lines mention it | none | 91,234,630 / 26,825,136 | created 2019, 461★/80 forks, active; the de-facto pure-Rust **decoder** | **decoder yes; fails as the encoder** |
| `zstd` (C binding) | 0.14.5 (2026-11-24) | BSD-3-Clause | **no** — `zstd-safe` is built with its `std` feature | yes (libzstd) | yes | `zstd-safe 8.4.0` → `zstd-sys 2.2.0` | C | `zstd-safe/build.rs` + `zstd-sys/build.rs` and `cc 1.0.45` | 541,515,789 / 156,758,549 | gyscos/zstd-rs, long-lived | **fails the no_std rule; not offered** |

### Rejected in one line

| Crate | Why it is not in the table above |
|---|---|
| `zstd-pure-rs` 0.2.0 | Its own lib docs: "A proper `no_std` variant is a future effort"; `default = ["std"]` and `mt` pulls `rayon`. Fails the no_std rule. |
| `mzstd` 0.2.17 | `no_std` exists but requires `alloc` plus `fearless_simd`, `branches`, `thiserror`, `borrowed-buf`; 3.6 MB source, four transitive deps. A heavier supply chain than either finalist for no demonstrated gain. |
| `zstd-codec` 0.10.1 | Technically ideal (no deps, `cfg_attr(no_std)`, encoder+decoder) but the crate was first published 2026-12-06 and has 373 downloads — five days old. Not vet-able today. |
| `zstd-complete` 0.3.0, `rusty_zstd` 0.5.2, `zstd-pure-rs`, `zstd-turbo` 0.1.0, `zenzstd` 0.2.1 | Each is a young or thinly evidenced pure-Rust codec. `rusty_zstd` is the closest of them (no_std + alloc, 4.7k downloads) but has a fifth of structured-zstd's install base and no build probe was spent on it; the two finalists dominate it on evidence. |
| `zstd-zero` 0.2.1 | Decoder only, allocation-free streaming — no encoder. |
| `lz4_flex` 0.14.2 | Not Zstd; and the tree already carries its own audited 4 KiB LZ4 (`ds::lz4`). |
| `libzstd-rs-sys` `=0.0.1-prerelease.2` | The `rust-backend` of `zstd-sys`: a pre-release shim (`max_stable_version` is `0.0.0`, no repository metadata) under a `std` build script. Not a foundation to pin. |

## 2. Measured behavior (host, release, 64 KiB blocks)

Percentages are stored size / 65,536; lower is better. Times are per block,
release build, one host run (Apple arm64) — a survey, not a benchmark.

| Block | LZ4, 16 pages | zstd-rs L3 | structured-zstd L3 | ruzstd Fastest |
|---|---:|---:|---:|---:|
| zero | 0.69% | 0.04% | 0.04% | 0.14% |
| repeated text | 2.23% | 0.13% | 0.13% | 0.21% |
| sparse struct-like | 5.94% | 4.15% | 4.15% | 5.11% |
| incompressible noise | 100.05% | 100.02% | 100.02% | 100.01% |

| Encode µs/64 KiB | zero | text | sparse | random |
|---|---:|---:|---:|---:|
| `ds::lz4`, 16 pages | 33-43 | 21 | 25-27 | 9 |
| zstd-rs L3 | 9 | 6 | 22 | 21 |
| structured-zstd L3 | 8 | 6 | 22 | 21 |
| ruzstd Fastest | 90-92 | 75-76 | 98 | 531 |

Decode: zstd-rs 8.7 / 4.8 / 6.3 / 1.0 µs (zero / text / sparse / random).
The two finalists produced **identical sizes on every class** and decode each
other's frames; the difference between them is provenance and audit surface,
not compression.

Notes that fall out of the measurement:

- On incompressible data both Zstd crates emit stored blocks with a 3-byte
  block header (100.02%); the LZ4 16-page framing costs 2 bytes per page
  (100.05%). Both are above 100%, which is exactly why D-22's fallback
  (`compressed_size >= original_size` → store raw, tag `COMPRESS_NONE`) is
  needed regardless of codec.
- `ds::lz4` is 1.4× worse than level-3 Zstd on the sparse class and 17× worse
  on text, while being roughly the same speed or slower than Zstd on three of
  four classes (it is much faster only on noise, where it gives up early).
- A real Zstd crate **allocates internally** (window, entropy state): both
  finalists' encoders write into a `Vec`, and their decoders accept a cap and
  an output buffer. The plan's "no heap allocation in the codec path" is
  literally true only of the in-tree LZ4, whose caller supplies the 8 KiB
  hash table and the destination. **Recorded deviation (as built):** the
  chosen codec allocates its frame once per `put`; the store's own scratch
  stays one `BLOCK_SIZE` buffer, and decompression writes into a buffer sized
  exactly from `original_size`. No codec allocation is hidden from the
  caller, and none is sized from an untrusted field.

## 3. The in-tree 4 KiB LZ4 codec (`ds::lz4`)

What exists today: `compress_4k`/`decompress_4k` over exactly 4,096-byte
pages, standard LZ4 raw block format, caller-supplied `[u16; 4096]` dict,
zero heap allocation, `#![forbid(unsafe_code)]` by module, every malformed
input an `Err` (MEM-21, plan 17-02). It is **not Zstd**: no frame header, no
levels, no checksums; `port/src/swap.rs` owns checksum framing (D-12).

Natural framing for a 64 KiB Venti block: 16 independent 4 KiB pages, each
with a little-endian `u16` length, `0` meaning "raw page follows" (measured
above). A page that does not shrink is stored raw, which is D-22 at page
granularity.

Consequences the checkpoint must see:

- It satisfies the zero-dependency, zero-heap and no-unsafe posture outright
  and needs no package-legitimacy gate.
- It has **no compression level**, so D-21's "level 3 ingest, 9-15 only in
  consolidation" cannot be expressed. `ConsolidationPolicy` would still have
  a 40% trigger, but the target "level 9" would be vacuous — consolidation
  would be a compaction, not a re-encode at a stronger setting. Choosing this
  option therefore amends D-21 as well as STOR-04's wording.
- Its ratio on realistic sparse pages is ~1.4× worse than Zstd; on text and
  zero pages the absolute numbers are tiny either way.

## 4. Why "an in-tree Zstd subset" is not a plan task

An honest size estimate, from the crates measured above (source lines
include in-file test modules):

| Implementation | Source | What it covers |
|---|---:|---:|---|
| `ruzstd` 0.9.1 | 12,642 lines / 52 files | production decoder + **one** encoder level (`Fastest`) |
| `zstd-rs` 0.1.0 | 5,781 lines / 43 files | decoder + encoder, levels -7..22, dictionaries |
| `structured-zstd` 0.4.4 | 173,022 lines / 240 files | decoder + encoder, SIMD tiers, legacy frames, dictionaries, CLI |

A correct Zstd subset needs at minimum: frame and block headers, FSE
(normalisation, decode and encode tables), Huffman (weights, 1- and 4-stream,
decode and encode), sequence execution with repeat offsets, at least one match
finder, XXH64, and a decoder hardened against untrusted input — plus the
cross-implementation vector harness that makes any of it trustworthy. The
cheapest credible subset is on the order of ruzstd's first two columns, i.e.
~6-12k lines and several weeks, with a test surface larger than this whole
phase. It is not a plan task and is not offered as one.

## 5. The three options the checkpoint offers

### Option 1 — `pure-rust-zstd`: pin the pure-Rust, no_std-capable Zstd crate

**Recommended crate: `structured-zstd 0.4.4`.** The exact line
`venti/Cargo.toml` would gain (below the existing `crypto`/`ds` entries):

```toml
structured-zstd = { version = "=0.4.4", default-features = false, features = ["kernel-scalar"] }
```

Named alternative, if the owner prefers the smaller, unsafe-free codec and
accepts its provenance: `zstd-rs 0.1.0`, exact line

```toml
zstd-rs = { version = "=0.1.0", default-features = false }
```

The probe result for both is §6. Pros: STOR-04 is met as written (real level
3; numeric levels through 22, so the 9-15 consolidation band exists); no C
toolchain, no build script, no FFI; the engine stays `no_std` for the kernel
and userland targets. Cons: a new dependency and a new supply chain; the
plan's zero-heap ideal is not literally met (§2); structured-zstd is a large
crate (173k lines, 98 files with `unsafe`, 8.49 MB release rlib for the
none-elf target) whose `Default` preset is a dfast matcher "may evolve" — use
`Level(3)`, not `Default`; zstd-rs is technically cleaner (5.8k lines,
`forbid(unsafe_code)`, 0.94 MB rlib) but its repository was created and last
pushed the day of its only release, with no stars, forks or later activity,
so it fails the package-legitimacy gate as `[SUS]` until the owner says
otherwise.

### Option 2 — `in-tree-lz4`: ship the in-tree 4 KiB LZ4 codec, Zstd reserved

**Adds no `[dependencies]` line.** `ds = { path = "../ds" }` is already in
`venti/Cargo.toml`; the codec is `ds::lz4`.

Pros: zero new dependency and zero new supply chain; already audited,
`forbid(unsafe_code)`, zero heap; the 16-page framing is simple and measured
(§3); works today on both targets by construction. Cons: it is not Zstd; the
ratio is worse (§2); **and it has no levels**, so STOR-04's text and D-21's
9-15 consolidation target both need a dated owner amendment. The tag's
`COMPRESS_LZ4 = 2` already exists, so the format change is nil — the
requirement change is the cost.

### Option 3 — `none-pending`: ship `COMPRESS_NONE`, leave STOR-04 pending

**Adds no `[dependencies]` line.** `NoCompressor` stays the store's default;
`compression_algo` keeps its reserved values.

Pros: no dependency, no requirement amendment, no package-legitimacy gate;
every other engine plan (13-06 onwards) proceeds; the seam and the
consolidation policy are still testable with the test-double codec. Cons: no
compression ships; STOR-04 and part of SCALE-03 stay open and must be
recorded as pending, not silently claimed; the 9-15 band remains a policy
with no codec behind it.

## 6. Probe results (pinned toolchain, both none-elf targets)

Scratch workspace outside the repo; each probe is a `#![no_std]` +
`extern crate alloc` crate that calls the candidate's real encoder and
decoder. Builds were `cargo build` (rlib), not `check`, over
`-Z build-std=core,alloc`:

| Probe dependency | `x86_64-unknown-none-elf.json` | `aarch64-unknown-none-elf.json` |
|---|---|---|
| `zstd-rs = "=0.1.0"` (`CompressionConfig::DEFAULT`, level 3) | **build ok**, 0.94 MB release rlib | **build ok** |
| `structured-zstd = { version = "=0.4.4", default-features = false, features = ["kernel-scalar"] }` (`CompressionLevel::Level(3)`) | **build ok**, 8.49 MB release rlib | **build ok** |
| `ruzstd = { version = "=0.9.1", default-features = false }` (`CompressionLevel::Fastest`) | **build ok**, 1.20 MB release rlib | **build ok** |

No `compile_error!`, no feature resolution to `std`, no build script ran, and
no transitive dependency entered the scratch lock beyond the candidate itself
(the lock lists exactly `ruzstd`, `structured-zstd`, `zstd-rs` and the local
`ds` used by the host measurement). `structured-zstd`'s own guard that
refuses `kernel-sse`/`kernel-avx2` on a soft-float x86 target was exercised
by the probe and is satisfied by `kernel-scalar` alone.

## 7. Recommendation, and its risk

**The evidence favours Option 1 with `structured-zstd 0.4.4`**, and the
owner took it on 2026-12-12. It is pinned exact and trimmed to
`default-features = false, features = ["kernel-scalar"]`; the installed line
is in `venti/Cargo.toml` with its provenance comment, and the lock carries
the checksum above.

Why: it is the only candidate that combines (a) a real level-3 encoder and a
numeric ladder covering 9-15, (b) a proven `no_std` build on both none-elf
targets on the pinned toolchain, (c) zero mandatory dependencies and no build
script, and (d) a real, traceable maintenance record (six months of history,
three releases, an active repository, 114k recent downloads). Its measured
ratio equals the alternative's on every class.

The risk to accept: a 173k-line dependency with `unsafe` in its core paths
(including the unconditional unaligned-load histogram), far wider than the
slice STOR-04 needs (legacy frames, dictionaries, SIMD tiers, C ABI, CLI are
compiled out or unused), and a soft-float feature constraint that must be
pinned with the version. Mitigation: pin `=0.4.4`; add it only after the
owner's word and the package-legitimacy record; keep the codec behind the
`Compressor` trait so no crate type reaches `store.rs`; probe both targets in
Task 2 before the dependency commit and record the result here.

If the owner will not accept that surface, **`zstd-rs 0.1.0` is the
technically superior codec but not yet a legitimate auto-install** (single-day
repository, one release, no community signal). It is offered as the named
alternative and should be chosen only with the owner's explicit acceptance of
that provenance.

If no pure-Rust crate is acceptable, **Option 2 (in-tree LZ4)** is the
conservative fallback, at the price of a dated STOR-04 and D-21 amendment;
**Option 3** is the "no compression this phase" answer.

## 8. What the owner is asked to say

One word, as the checkpoint's resume signal:

`pure-rust-zstd` (and, if the alternative is meant, say `structured-zstd` or
`zstd-rs`), `in-tree-lz4`, or `none-pending`.

Nothing enters `venti/Cargo.toml` before that word. This document is the
record the checkpoint reads; Task 2 records the decision, the exact pin and
the probe under D-20 in `13-CONTEXT.md`.

### Evidence commands (reproducible)

```text
cargo search / crates.io API:  https://crates.io/api/v1/crates?q=<term>
source:                        https://static.crates.io/crates/<name>/<name>-<ver>.crate
build probe:  nix develop -c bash -c \
  'cd <scratch> && cargo build -p probe-<name> \
     --target <repo>/lib/<triple>-unknown-none-elf.json -Z build-std=core,alloc'
host measure: nix develop -c bash -c 'cd <scratch> && cargo run --release -p bench-codecs'
```
