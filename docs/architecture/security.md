# Security architecture

> **Status:** Current implementation with explicit trust and verification boundaries; not a claim of whole-system assurance.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** Threat model, authenticated transport, `RFNOLEGACY` and legacy containment, certified sessions, migration identity, and the unsafe-code boundary. The older [threat-model draft](../threat-model.md) contains historical status; current code and the ledgers linked here take precedence.

## Threat model

### Assets and attackers

The primary assets are process memory, authenticated session secrets and channel keys, capability tokens, file/lease state, principal identity, and the integrity of data crossing node boundaries. The main attacker classes are:

- an on-path adversary that reads, injects, replays, splices, drops, delays, or reorders packets;
- a malicious local process probing MMU, namespace, device, snapshot, or legacy-channel boundaries;
- an authenticated principal attempting to exceed its capability, group, RBAC, or lease authority;
- a cleartext legacy peer and anyone on its path;
- a malicious or unresponsive lease holder attempting to stall other clients;
- forged discovery/route sources attempting to move a peer or publish unauthorized service state.

The memory boundary is hardware MMU isolation (`CR3`, `TTBR0`, or `satp`) with user/kernel separation and read-only executable mappings. It is not a software key-per-process boundary.

```mermaid
flowchart LR
    subgraph U[Untrusted inputs]
        NET[Network frames and route hints]
        PROC[User syscalls and device writes]
        LEGACY[Cleartext legacy peers]
        SNAP[Migration snapshots]
    end

    subgraph B[Enforcement boundaries]
        AEAD[Authenticated transport + replay checks]
        MMU[MMU + closed syscall surface]
        GATE[RFNOLEGACY + legacy gateway]
        DECODE[Bounds-checked wire + principal/policy checks]
    end

    subgraph T[Trusted state]
        MEM[Process memory]
        KEYS[Factotum and channel keys]
        FILES[Files, capabilities, leases]
        ID[Principal and certified sessions]
    end

    NET --> AEAD --> KEYS
    NET --> AEAD --> FILES
    PROC --> MMU --> MEM
    LEGACY --> GATE --> FILES
    SNAP --> DECODE --> ID
    SNAP --> DECODE --> MEM
```

**Direction and status:** untrusted inputs cross left-to-right only after their respective checks. These are independent boundaries; a valid network session does not make a snapshot trustworthy, and a valid principal does not make a legacy channel safe.

### Explicitly out of scope or not solved

- Physical DRAM bus probing, cold-boot attacks, and arbitrary code execution in kernel context.
- Software encryption of all pages at rest. The v3.0 rescope removed the older software-RAM-encryption baseline; sealed pager/migration frames are a specific mechanism, not a general memory-encryption guarantee.
- Compromise of `factotum`, the domain authority, or a replica holding the cluster signing secret.
- All denial-of-service forms, timing/cache/speculative side channels, and traffic analysis. AEAD authenticates but does not hide control headers, message types, sizes, handles, or timing.
- Treating a performance target, host mock, or successful unit test as a hardware security proof.

## Authenticated transport and capability checks

The `9P2000.aead` implementation uses ChaCha20 payload protection and keyed BLAKE3 authentication. Control headers remain visible but are authenticated; replay windows, sequence validation, rekey handling, and fail-closed MAC checks protect against injection, splicing, and replay. Authenticated identity and capabilities are required for pooled connections and privileged operations.

Optional feature families exist in source for reliable BulkPage, multipath, RAS callbacks, page manifests, and fenced burst writes. The current default registry is deliberately conservative: [`port/src/features.rs`](../../port/src/features.rs) keeps `IMPLEMENTED_FEATURES = 0`, and default offer/requirement/server policies are zero. Do not assume an optional feature is enabled merely because its implementation and tests exist.

Current live evidence is narrower than the whole protocol surface:

- The [mesh telemetry ledger](../mesh-telemetry/VERIFICATION.md) records two passing aarch64 HVF QEMU runs for sealed transport, owner/auditor/denied identities, and signed policy sequence reload on one held session.
- A follow-up aarch64 QEMU discovery/roaming/rebind gate passed twice, including fresh Noise reclaim-token refresh and a single mount control write.
- Symmetric x86_64 QEMU execution needs an x86_64-linux venue. Physical network/fleet evidence and the unified minimega migration matrix remain pending.

## `RFNOLEGACY` and legacy containment

`RFNOLEGACY` is `rfork` bit 18. A channel marked `untrusted_wire` is refused to a flagged process across name resolution, open/create, bind/mount, and inheritance paths. `legacy_mount_fd` treats an already marked channel, a `#D` SSL session, or a `#I` network conversation as legacy unless the mount completes the sealed protocol. A local `#|` pipe is not itself a legacy wire.

The cleartext gateway accepts `9P2000`, `9P2000.u`, `9P2000.e`, and `9P2000.L`. Each `LegacySession` owns ingress and egress bounce frames. Frames are decoded and encoded there, then the whole frame is zeroized and the architecture cache-clean hook runs. The kernel heap is non-pageable in this implementation; the gateway does not claim that cleartext never exists anywhere else.

```mermaid
sequenceDiagram
    autonumber
    participant P as Cleartext legacy peer
    participant G as LegacySession gateway
    participant C as Chan / namec
    participant U as User process

    P->>G: 9P2000 / .u / .e / .L frame
    G->>G: Copy into ingress bounce, validate and dispatch
    G->>G: Encode reply in egress bounce
    G-->>P: Reply bytes
    G->>G: Zeroize both frames + cache clean hook
    G->>C: Mark resulting chan untrusted_wire
    alt Process has RFNOLEGACY
        U->>C: walk / open / create / bind / mount / inherit
        C-->>U: Eperm: permission denied: RFNOLEGACY
    else Process has no RFNOLEGACY and operation is permitted
        U->>C: Use legacy channel
    end
```

**Boundary caveats:**

- `RFNOLEGACY` is containment, not encryption. Cleartext on the legacy link is visible and modifiable by its peer and on-path attackers.
- A userspace process that pumps cleartext network data into a local pipe can hide that fact from the kernel's channel marker. The kernel cannot police semantics it cannot observe.
- Migration restore latches `RFNOLEGACY` before namespace and descriptor replay, so a snapshot cannot silently attach an untrusted channel to a flagged target.
- `private` marks a process non-migratable and sets both `PRIVATE` and `NOSWAP` wire bits. The standalone `noswap` ctl verb is currently a compatibility no-op.

Sources: [`port/src/legacy_9p.rs`](../../port/src/legacy_9p.rs), [`port/src/namec.rs`](../../port/src/namec.rs), [`port/src/rfork.rs`](../../port/src/rfork.rs), and [`port/src/devproc.rs`](../../port/src/devproc.rs).

## Certified sessions and migration identity

Certified sessions bind a verified login bundle to a fresh 128-bit SID. `factotum login-v3` receives protected profile material over a private pipe; `#c/principal` is read-only and identity propagates across fork and exec. A name or SID alone grants nothing: the signed issuer/serial, UID, policy domain, membership, and current revocation state matter.

```mermaid
sequenceDiagram
    autonumber
    participant L as Login / viewer
    participant F as Factotum + policy
    participant R as rio persistent + seat
    participant J as Register-only migration job

    L->>F: login-v3 over protected private pipe
    F->>F: Verify key, witness, mapping, CPU membership, mint SID
    F-->>L: Bind #c/principal across process tree
    L->>R: Start persistent compositor and separate seat
    R-->>L: session list / attach / detach / logout
    opt ARM64 migsum handoff only
        J->>F: Request migration with migration profile
        F->>F: Check migrate + cpu_access, image, policy, one-use grant
        J->>J: Freeze, export v3 snapshot, source reaps before commit
        F->>J: Restore only validated migsum continuation
        J-->>F: Sealed progress + original SID
        F->>J: Stop on logout, revocation, or 5 s heartbeat loss
    end
```

The certified migration backend is intentionally narrow: one single-threaded ARM64 `migsum` job whose live state fits in validated registers. It does not install a remote stack pointer, exception level, or arbitrary return address. The destination verifies image digest, nested signatures, current policy, SID, membership, and a one-use grant. It favors no double execution over automatic recovery after the source retires.

The general-purpose `migd --serve` / `--migrate` implementation now supports frozen containers and full process state, but it is a different path with classic 9P2000 transport and different evidence. It must not inherit the certified protocol's security claims. See [live process migration](live-process-migration.md) and the [IS-5 handoff record](../../.planning/desktop-milestone/IS5-HANDOFF.md).

Operator commands are in [certified sessions](../certified-sessions.md):

```text
session list
session attach -w SID
session attach -f SID
session detach
session logout
```

## Unsafe-code boundary

The project does **not** have a single blanket “all Rust is unsafe-free” boundary. Its actual rule is narrower and auditable:

| Area | Current rule |
|---|---|
| `crypto/` | Crate-wide `#![forbid(unsafe_code)]`. |
| `drivers/` | Crate-wide `#![forbid(unsafe_code)]`; dependency direction is `arch -> drivers -> port`. |
| Most portable `port/` modules | Module-level `#![forbid(unsafe_code)]`, including migration wire codecs, `devproc`, `devaudio`, `devvm`, and the legacy gateway. |
| Named `port/` exceptions | `globalalloc`, `mcslock`, `framestore`, and `devip_waker` contain production unsafe sites; `port/src/lib.rs` documents them. |
| `ds/` | Unsafe is confined to named TPHT pointer and SIMD modules; many other modules explicitly forbid it. |
| Architecture crates | Privileged instructions, raw page-table access, context switching, MMIO, and selected SIMD operations use audited unsafe blocks behind safe interfaces. |
| Userspace | Not universally unsafe-free. For example, architecture-specific NEON/RVV inference kernels use documented unsafe operations while `migd`, `migctl`, `migwork`, `netmgr`, `audiomux`, and `r9-waybridge` forbid unsafe code. |

[`UNSAFE-AUDIT.md`](../../UNSAFE-AUDIT.md) is the site-by-site ledger. The general-purpose migration delta records 21 new aarch64 blocks and six new x86_64 blocks, while the portable migration crates add none. Every unsafe block requires a local safety invariant; a safe trait or codec does not prove the implementation below it is correct.

Wire parsers prefer explicit little-endian byte codecs, checked lengths, canonical zero padding, and count ceilings over packed native structs. This avoids alignment traps and makes hostile snapshot/network input a validation problem rather than a raw-pointer cast.

## Evidence and remaining assurance work

| Protection | Implementation | Host evidence | QEMU / physical boundary | Remaining work |
|---|---|---|---|---|
| MMU process isolation | Architecture page tables and W^X user mappings | Kernel and migration restore tests | No physical-adversary claim | Booted negative tests and continuous architecture coverage |
| AEAD transport | Sealed sessions, replay checks, capabilities, rekey | Protocol, packet, RBAC, and identity suites | Named aarch64 HVF sealed-session runs; x86_64 and physical pending | Full feature/venue matrix, fleet and physical evidence |
| Legacy containment | Bounce scrub/cache hook, untrusted markers, `RFNOLEGACY` refusals | Legacy gateway and namec tests | No universal userspace-proxy containment claim | Live cleartext interop and migration restore adversarial cases |
| Certified sessions | Signed identity, SID lifecycle, policy and one-use migration grant | Identity/admission suites | Historical named ARM64 HVF acceptance; not x86_64 or arbitrary processes | Preserve separation from general-purpose migration and expand only with new evidence |
| Unsafe boundary | Module forbids plus audited exceptions | Lint/audit and unit tests | No proof of absence of memory-safety bugs | Keep audit synchronized with every new unsafe site |

The correct assurance statement is therefore scoped: r9 has substantial safe-Rust boundaries and host-tested security mechanisms, with selected aarch64 QEMU evidence. It does not yet have comprehensive x86_64, physical, fleet, or whole-system security verification.
