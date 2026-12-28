# Glossary

| Term | Meaning |
|---|---|
| **9P2000.aead** | r9's authenticated, encrypted extension of the 9P2000 file protocol, with lane-separated keys and distributed operations. |
| **APEX** | The vendored C/C++ runtime used for native compiler and LLVM tooling; never mixed with classic APE in one binary. |
| **BulkPage** | The AEAD lane and page-chunk representation used for efficient bulk data and sealed-page staging. |
| **ClientSet** | A compact set of leaseholding clients with inline storage and non-downgrading Roaring spill. |
| **CRL** | A certificate revocation list. r9 uses signed envelopes and Roaring/full-width sets; this is distinct from RBAC policy updates. |
| **domctl** | The domain-administration CLI for authorities, certificates, invitations, CRLs, RBAC, and related workflows. |
| **Domain Authority** | The trust root or delegated issuer for an r9 mesh domain. |
| **ELF64** | The native static executable format loaded directly by the r9 kernel. |
| **exportfs** | The file-export server side of the mesh/9P boundary. |
| **factotum** | Plan 9's credential agent, implemented in Rust for r9 and extended for mesh authentication. |
| **FidTable** | The sharded generational slab that owns stateful file handles. |
| **Fossil** | r9's mutable filesystem with snapshots, caching, GC, and optional Venti archival/storage integration. |
| **FROST** | Threshold Ed25519 signing used by Roads ceremonies without changing verifier semantics. |
| **GCRA** | Generic Cell Rate Algorithm, used for bounded quota and congestion feedback. |
| **Generation** | A complete declarative system realization produced and activated by `r9-rebuild`; also a key/policy epoch in protocol contexts. |
| **GPUI** | r9's native graphics and presentation framework. |
| **Harvey** | The 64-bit Plan 9 derivative used as r9's original donor/userland supply; retired and read-only in the current architecture. |
| **IdSet64** | A full-width identity set supporting large serial/UID domains and canonical `R9IDSET1` encoding. |
| **libstd_r9** | The Rust standard-library overlay and platform abstraction that runs ordinary Rust `std` programs on Plan 9 primitives. |
| **MeshCert** | The legacy fixed-size Ed25519-signed mesh certificate profile; distinct from variable-length identity-v2 records. |
| **MeshLane** | An independent AEAD traffic lane: Control, Metadata, or BulkPage. |
| **MeshBeaconV1** | The signed 208-byte discovery beacon used for service announcement and health tracking. |
| **meshviz** | The native GPUI visualizer for bounded mesh telemetry. |
| **migd / migctl** | The live-migration daemon and operator control interface. |
| **minimega** | The external VM orchestration system targeted by the unified multi-node experiment catalog. |
| **Namespace** | A process's configurable view of file-oriented resources, constructed through binds and mounts. |
| **Nix / nixcfg** | Nix supplies reproducible host development/builds; `r9-nixcfg` evaluates the supported configuration subset and projects a typed guest `NodeSpec`. |
| **NodeSpec** | The validated, canonical configuration representation consumed by generation and image tooling. |
| **Noise_IKpsk2** | The authenticated key-exchange profile used to establish mesh sessions with factotum-held identity and pre-shared material. |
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
| **RBAC** | Role-based access control with stacked role inheritance, scopes, principal overrides, and provider ceilings. |
| **rc** | The Plan 9 command shell and its language, now implemented in Rust for r9. |
| **RFNOLEGACY** | The `rfork` flag at bit 18 that refuses legacy/untrusted-wire operations across the process lifecycle. |
| **rio** | The native r9 window system and desktop. |
| **R9MS** | The mesh telemetry record and inspection format. |
| **R9RBAC01 / R9RBAC02** | Signed RBAC policy envelope versions; v2 adds the quota extension. |
| **R9VIDX01** | The disk-backed Venti score-index format with a bounded hot RAM cache. |
| **Roads / roadssrv** | The federated identity/capability-arbitration architecture and its daemon. |
| **Roaring bitmap** | A chunked integer set representation using array, bitmap, or run containers; used for page pools, CRLs, leases, and more. |
| **RON/gob** | Minimega's native control handshake and Go-gob message protocol required for true `vm cc` interoperability. |
| **SELF-01…06** | The native self-hosting requirements covering rustc, rust-lld, APEX, LLVM/Clang, carried bootstrap, and full self-compilation. |
| **StatelessCap** | A volume/scope capability that avoids allocating a stateful FID slot. |
| **StatefulHandle** | The 8-byte generational handle resolved through the FidTable. |
| **Starship / r9-starship** | The `starship.toml`-compatible native prompt engine and optional `/srv/starship` daemon. |
| **TPHT** | The succinct concurrent hash table using Feistel mixing, quotienting, tiny pointers, and overflow banks. |
| **Track P** | The program that replaced Harvey kernel devices and userland with native Rust implementations. |
| **Treclaim(LIVE_SWAP)** | The authenticated operation used to transfer/reclaim stateful handles during live migration without unrelated lease revocation. |
| **Venti** | The append-only content-addressed storage engine using BLAKE3 scores. |
| **Venus** | The VirtIO-GPU/Venus acceleration path and related resource/migration protocols. |
| **WINDOWS ledger** | The cross-phase defect and deviation register in `.planning/WINDOWS.md`. |
