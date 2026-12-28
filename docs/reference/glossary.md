# Glossary

| Term | Meaning |
|---|---|
| **9P2000.aead** | r9's authenticated, encrypted extension of the 9P2000 file protocol, with lane-separated keys and distributed operations. |
| **APEX** | The vendored C/C++ runtime used for native compiler and LLVM tooling; never mixed with classic APE in one binary. |
| **BulkPage** | The AEAD lane and page-chunk representation used for efficient bulk data and sealed-page staging. |
| **Canonical implementation** | The single production implementation accepted for a protocol or subsystem; retired or interim encodings are rejected rather than supported as profiles or fallbacks. |
| **ClientSet** | A compact set of leaseholding clients with inline storage and non-downgrading Roaring spill. |
| **CRL** | A certificate revocation list. r9 uses a signed `R9CRL\0\0\0` envelope with full-width UID and issuer-qualified serial sets; this is distinct from RBAC policy updates. |
| **domctl** | The domain-administration CLI for authorities, certificates, invitations, CRLs, RBAC, and related workflows. |
| **Domain Authority** | The trust root or delegated issuer for an r9 mesh domain. |
| **Detached resume selector (`EXT_RESUME_SELECTOR`)** | An opaque server-generated nonzero 32-byte value carried in the advisory 9P2000.aead extension bit 10 (40-byte padded TLV record), valid only on `Tattach`/`Rattach`. Emitted on certified `Rattach`, presented only on a fresh authenticated rebind/adoption `Tattach`, rotated on adoption, and never equal to or derived from `cap_token` or the raw old capability token. Detached sessions are bounded to 32 entries per listener and retained for 300,000 ms of monotonic time; expiry clunks retained FIDs and releases quota, lease, telemetry, and VFS state. Plain `Treclaim` remains accepted after adoption using the fresh session token; magic-tagged `Treclaim(LIVE_SWAP)` remains rejected. The addition comes from the dated 2026-12-28 owner direction after legacy deletion and changes no canonical identity, credential, CRL, grant, or Noise format. |
| **ELF64** | The native static executable format loaded directly by the r9 kernel. |
| **exportfs** | The file-export server side of the mesh/9P boundary. |
| **factotum** | Plan 9's credential agent, implemented in Rust for r9 and extended for mesh authentication. |
| **FidTable** | The sharded generational slab that owns stateful file handles. |
| **FID-aware ChanVfs** | The canonical export's per-FID kernel VFS (`port/src/mesh/chan_vfs.rs`). It owns a freshly reconstructed mapped-user namespace and per-export-FID kernel `Chan` open state (mode, format, offsets, and channel refcounts) instead of sharing open state by QID; the companion `ExportSession` holds leases, streams, quota, and other session state. Backend object identity for leases and metadata is `(dev, devno, qid.path)`, excluding `qid.vers`; synthetic `/net/mesh` telemetry is an optional read-only decorator rather than part of the writable backend. |
| **Fossil** | r9's mutable filesystem with snapshots, caching, GC, and optional Venti archival/storage integration. |
| **FROST** | Threshold Ed25519 signing used by Roads ceremonies without changing verifier semantics. |
| **GCRA** | Generic Cell Rate Algorithm, used for bounded quota and congestion feedback. |
| **Generation** | A complete declarative system realization produced and activated by `r9-rebuild`; also a policy, lease, or session epoch counter in protocol contexts. |
| **GPUI** | r9's native graphics and presentation framework. |
| **Harvey** | The 64-bit Plan 9 derivative used as r9's original donor/userland supply; retired and read-only in the current architecture. |
| **IdSet64** | A full-width identity set supporting large UID, GID, serial, and certificate-reference domains with canonical `R9IDSET\0` encoding and bounded decode limits. |
| **libstd_r9** | The Rust standard-library overlay and platform abstraction that runs ordinary Rust `std` programs on Plan 9 primitives. |
| **Loopback vs two-guest gate** | Distinct canonical export/rexec evidence tiers. The host loopback gate (`gates/mesh/canonical-export-rexec-clients.sh`) generates fresh canonical fixtures and drives host suites without a guest kernel; the two-guest QEMU gate (`nix run .#boot-r9-canonical-export-rexec-x64`) runs a guest A server and guest B client over a q35 stream link. A host loopback result is not QEMU/two-guest evidence, and an unrun or pending gate claims no pass. |
| **Mesh certificate** | A fixed 256-byte `R9MC` object with a 192-byte signed prefix; it binds domain, issuer, serial, node ID, X25519 transport key, and Ed25519 beacon signing key. |
| **Mesh credential** | A variable-size `R9CRED\0\0` bundle carrying one or two `R9MC` certificates and their canonical `R9IDSET\0` group sets (direct maximum 65,808 bytes; delegated maximum 131,600 bytes). |
| **MeshBeacon** | The canonical bounded discovery beacon (`R9BEACON`): a 136-byte fixed header, one canonical `R9IDSET\0` `req_groups` frame of at most 984 bytes, and a 64-byte Ed25519 signature, giving frames of 232 to 1,184 bytes. Used for service announcement and health tracking; admission is a pre-filter, not service authorization. |
| **MeshLane** | An independent AEAD traffic lane: Control, Metadata, or BulkPage. |
| **meshviz** | The native GPUI visualizer for bounded mesh telemetry. |
| **migd / migctl** | The live-migration daemon and operator control interface. |
| **minimega** | The external VM orchestration system targeted by the unified multi-node experiment catalog. |
| **Namespace** | A process's configurable view of file-oriented resources, constructed through binds and mounts. |
| **NamespaceBlueprint** | An immutable snapshot of a caller-visible mount topology captured before a canonical export's mapped-user worker starts: `slash` and `dot` paths plus ordered mount records with mount point, flags, kind, and replayable source specification. It carries metadata only and never clones a backend `Mnt`, `FID`, or `Chan`; the worker freshly reconstructs the mapped-user `Pgrp`, namespace, and root from it, and later live binds or unmounts do not expand an existing export. |
| **Nix / nixcfg** | Nix supplies reproducible host development/builds; `r9-nixcfg` evaluates the supported configuration subset and projects a typed guest `NodeSpec`. |
| **NodeSpec** | The validated, canonical configuration representation consumed by generation and image tooling. |
| **Noise_IKpsk2** | The authenticated key-exchange profile used to establish mesh sessions with factotum-held identity and pre-shared material. The `psk2` suffix is the Noise pattern notation, not a mesh profile version. |
| **PAQFS** | The compact read-only archive filesystem used for early boot and initrd payloads. |
| **PENDING_POP** | The Roads enrollment state awaiting proof of possession before a credential becomes active. |
| **Proc-macro pipe server** | The out-of-process static executable protocol that lets native rustc run procedural macros without `dlopen()` or shared objects. |
| **QTIMMUTABLE / QTLEASED / QTVOLATILE** | File volatility classes controlling immutable reuse, coherent leases, and uncached/volatile behavior. |
| **r9-inst** | The first-boot installer and provisioning system. |
| **r9-nixcfg** | The guest Rust configuration evaluator, schema, emitter, and parity counterpart to the host Nix modules. |
| **r9-rebuild** | The generation compiler, activation/switch/rollback tool, NVRAM manager, and service supervisor. |
| **r9cc / r9-cc** | r9's guest control responder. Existing private NDJSON/MMCC modes are distinct from native minimega RON/gob. |
| **r9pkgs / R9PKG01** | The declarative package catalog and signed package-index format used to realize Venti-backed package closures. |
| **r9SL** | r9's Linux microVM and Wayland integration subsystem. |
| **r9term** | The desktop/mobile terminal and remote-access client family. |
| **RBAC** | Role-based access control with stacked role inheritance, scopes, explicit principals, provider overrides and ceilings, and quotas, compiled into one canonical full-width policy image. |
| **RBAC policy image** | The signed `R9RBAC\0\0` policy with a 208-byte header and fixed sections for providers, claims, scopes, rules, principals, quota profiles, quota bindings, projections, and directory-backed membership; maximum 1,048,576 bytes. |
| **rc** | The Plan 9 command shell and its language, now implemented in Rust for r9. |
| **REXEC aname vs rexexec executable** | The protected-profile raw admission aname is exactly `rexec` and selects `Service::Rexec`; `rexexec` is the per-call server executable (client `rx`) expected on fds 0/1 under `listen` on TCP 17009, not the wire aname. `service=rexec` normalizes to the same `Service::Rexec` configuration; `/mnt/rexec`, `cpu`, and `import` are not aliases. |
| **RFNOLEGACY** | The `rfork` flag at bit 18 that refuses legacy/untrusted-wire operations across the process lifecycle. |
| **rio** | The native r9 window system and desktop. |
| **R9MS** | The mesh telemetry record and inspection format. |
| **R9VIDX01** | The disk-backed Venti score-index format with a bounded hot RAM cache. |
| **Roads / roadssrv** | The federated identity/capability-arbitration architecture and its daemon. |
| **Roaring bitmap** | A chunked integer set representation using array, bitmap, or run containers; used for page pools, CRLs, leases, and more. |
| **RON/gob** | Minimega's native control handshake and Go-gob message protocol required for true `vm cc` interoperability. |
| **Self-hosting** | The native r9 capability set covering `rustc`, `rust-lld`, APEX, Clang/LLVM, the carried Plan 9 C bootstrap, and rebuilding r9 and `rustc` on r9. See [Self-hosting](../development/self-hosting.md). |
| **Service::Rexec** | Canonical `cpusrv` admission service for remote execution: exact raw aname `rexec`, required effective group label `cpu_access`, fixed configured mapped account, and the existing `cpu` protected-profile kind. Membership is checked against canonical R9US and unified policy; `import` membership alone never authorizes shell execution. |
| **StatelessCap** | A volume/scope capability that avoids allocating a stateful FID slot. |
| **StatefulHandle** | The 8-byte generational handle resolved through the FidTable. |
| **Starship / r9-starship** | The `starship.toml`-compatible native prompt engine and optional `/srv/starship` daemon. |
| **TPHT** | The succinct concurrent hash table using Feistel mixing, quotienting, tiny pointers, and overflow banks. |
| **Native kernel-device and userland replacement** | The program that replaced Harvey kernel devices and userland with native Rust implementations; the in-repo Harvey checkout is retired. |
| **Treclaim(LIVE_SWAP)** | The authenticated magic-tagged batch used to transfer/reclaim stateful handles during live migration without unrelated lease revocation. Distinct from plain `Treclaim`; the LIVE_SWAP batch remains rejected on certified export sessions pending a separate migration contract. |
| **Venti** | The append-only content-addressed storage engine using BLAKE3 scores. |
| **Venus** | The VirtIO-GPU/Venus acceleration path and related resource/migration protocols. |
| **WINDOWS ledger** | Historical defect and deviation register in `.planning/WINDOWS.md`; chronology, not current status. |
