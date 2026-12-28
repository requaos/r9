# Decision record

> **Status:** Current guide to durable and superseding decisions.
> **Scope:** Summaries with links to the authoritative dated records, not replacements for owner decisions.

r9's decisions change through dated, explicit supersession rather than silent edits. Current behavior must still be checked against code.

## System boundaries

| Decision | Current consequence | Authority |
|---|---|---|
| The syscall table is closed. | New functionality uses files, namespaces, `rfork`, bind/mount, and 9P rather than POSIX emulation or ad hoc syscalls. Named exceptions such as the segment family require an explicit decision. | `.planning/PROJECT.md`, `.planning/REQUIREMENTS.md` |
| Native executables are static ELF64. | The kernel loads static ELF64 directly; the former `elf2aout` conversion path was removed. Harvey-era `a.out` remains a compatibility concern, not the native Rust target. | `STD-K06`, Phase 9 records |
| Software cryptographic memory is retired. | Isolation uses hardware MMU mechanisms. PKEY/WRPKRU shadow-frame designs and the old crypto `rfork` flags must not be reintroduced without a new owner decision. | v3.0 compendium and dated 2026-11-25 decision |
| `RFNOLEGACY` is bit 18. | It confines legacy/untrusted-wire behavior; older documents assigning bit 15 or reserving bits 18–20 for crypto are obsolete. | `port/src/rfork.rs`, `CORR-04` |
| Harvey is read-only and retired in-repo. | Required bootstrap artifacts are carried under `sys/bootstrap/`; Harvey is not a mutable source tree or flake input. External GitHub archival is a separate owner action. | Phase 16 and `tools/retire-check/` |
| Native self-hosting and Harvey retirement are separate milestones. | The carried bootstrap supply can retire before or independently of native compiler completion; current requirements record both native self-hosting and in-repo retirement evidence. | `SELF-01..06`, `RETIRE-01..05` |

## Data and cryptography

- **Keyed BLAKE3** is the MAC and content-addressing primitive where specified; “HMAC-BLAKE3” in old prose means keyed BLAKE3 with truncated output, not HMAC over BLAKE3.
- **ChaCha20 follows RFC 8439:** a 32-bit block counter and 96-bit nonce. The wire nonce includes a derived per-direction prefix and an 8-byte sequence value.
- **TPHT** is the primary succinct concurrent hash structure for caches and indices. Funnel Hashing is not a primary-path implementation.
- **Roaring sets** provide integer set algebra, with full-width `IdSet64` used where 32-bit serial/UID domains are insufficient.
- **The FidTable is a sharded generational slab**, not a TPHT table that can evict authoritative state. Its wire handle remains eight bytes.
- **Unsafe boundaries are explicit.** TPHT growth and SIMD paths are audited exceptions; design documents claiming blanket `forbid(unsafe_code)` must be checked against each crate's actual attributes.

## Protocol and identity

- 9P2000.aead uses direction-, lane-, and generation-separated keys, two-stage Header/Payload authentication, exact-length bodies, and explicit feature negotiation.
- Resilience features are policy-gated. The presence of a codec or transport implementation does not make a feature default-on.
- Legacy fixed-size MeshCert/Noise records and newer variable-length identity-v2 records are separate profiles. No global byte-size substitution is valid.
- RBAC policy mutation and identity revocation are different operations. Routine role/policy changes should not mint certificates or add serials to CRLs.
- `R9RBAC02` adds quotas in Sections 6 and 7; Section `0x05` remains the IndexArena. Policy generations use full `u64` internally.

## Declarative systems and evidence

- Nix and the guest Rust `r9-nixcfg` evaluator must maintain option/default/validation parity. The option reference is generated, not an independent schema.
- `r9-rebuild` generations are staged and activated atomically, with recovery and rollback distinct from destructive factory reset.
- The unified minimega catalog uses a 13-node superset and stable experiment IDs. Older subsystem documents provide rationale but do not define competing registries.
- Native minimega compatibility means the pinned RON/gob protocol. Private r9-cc NDJSON/MMCC framing is not a substitute.
- Host, native-cc, standalone QEMU, minimega-functional, benchmark, and physical evidence remain separate. Required legs cannot be silently skipped.

## Superseded designs

The following belong in history rather than current guidance:

- software RAM encryption, shadow frames, and PKEY-based sibling isolation;
- `RFCKEY`, `RFROBASE`, and `RFRANDMEM`;
- TPHT-backed authoritative FidTable storage;
- Rust rewrites of Harvey's `6c`/`6a`/`6l` and classic APE;
- an `a.out`-only native Rust toolchain and mandatory ELF conversion;
- the superseded Phase 5 plan under `.planning/milestones/superseded/`;
- symmetric team-write and other retired minimega scenario variants listed in `docs/minimega-experiments/EXPERIMENTS.md`.

See the [timeline](../history/timeline.md) for when these decisions changed and the [documentation source map](source-map.md) for where their records live.
