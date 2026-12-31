# r9 documentation

**Plan 9 from Bell Labs, reimagined in Rust.**

r9 is a bootable, network-oriented operating system with an SMP kernel, a native Rust userland, and the authenticated `9P2000.aead` protocol. Plan 9's per-process namespaces, file-oriented devices, `rfork`, and 9P remain central; native Rust programs use `libstd_r9` and run as static ELF64 binaries.

Harvey is retired and archived read-only. Its remaining bootstrap inventory is carried in this checkout. **Native self-hosting has been demonstrated on aarch64:** r9 has rebuilt its own kernel and userland, booted the result to rio, and shown that Stage-1 and Stage-2 `rustc` produce identical `rhello` binaries. Some symmetric x86_64 live gates remain venue-pending; see [Self-hosting plan and status](development/self-hosting.md) for the evidence boundary.

> **Documentation status:** Canonical current documentation is being consolidated here from the historical design and execution corpus. Each page identifies implementation and verification boundaries.
> **Baseline:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.

## Start here

- [Architecture overview](architecture/overview.md)
- [Development with Nix](development/nix.md)
- [Testing and CI](development/testing-and-ci.md)
- [Current status and roadmap](reference/status-and-roadmap.md)
- [Development timeline](history/timeline.md)
- [Documentation guide](development/documentation.md)

## Architecture and userland

- [Kernel, SMP, and memory](architecture/kernel-and-memory.md)
- [Data structures](architecture/data-structures.md)
- [Native Rust standard library](architecture/native-std.md)
- [Live process migration](architecture/live-process-migration.md)
- [Networking and services](architecture/networking.md)
- [Virtualization and distributed inference](architecture/virtualization-and-inference.md)
- [Security and safety boundary](architecture/security.md)
- [rc language specification](userland/rc.md)

## Protocols, identity, and mesh

- [9P2000.aead protocol](protocols/9p2000-aead.md)
- [Identity and credential formats](mesh/identity-and-credential-formats.md)
- [Mesh domains and domctl](mesh/domains-and-domctl.md)
- [Discovery and enrollment](mesh/discovery-and-enrollment.md)
- [RBAC and quota policies](mesh/rbac-and-quotas.md)
- [User capabilities, groups, and service admission](mesh/user-capabilities.md)
- [Roads federated identity](mesh/roads.md)
- [CPU service and remote execution](mesh/cpu-service.md)
- [Mesh telemetry and meshviz](mesh/telemetry-and-meshviz.md)

## Storage

- [Fossil and Venti](storage/fossil-and-venti.md)
- [Storage durability](architecture/storage-durability.md)
- [PAQFS and early boot](storage/paqfs-and-boot.md)

## Declarative systems

- [r9-nixcfg modules](configuration/nixcfg.md)
- [Generated Nix option reference](r9-nix-options-reference.md)
- [r9-rebuild](configuration/r9-rebuild.md)
- [Packages, installation, and recovery](configuration/packages-and-installation.md)
- [Self-hosting plan and status](development/self-hosting.md)

## Desktop and hardware

- [Rio appearance and window ornamentation](desktop/rio-appearance.md)
- [Desktop applications and r9term](desktop/applications-and-terminal.md)
- [Hardware platforms and composable drivers](architecture/hardware.md)

## Experiments and history

- [Minimega experiment catalog](experiments/minimega/README.md)
- [Development timeline](history/timeline.md)
- [Decision record](reference/decisions.md)
- [Glossary](reference/glossary.md)
- [Documentation source map](reference/source-map.md)

## A typical file operation

```mermaid
sequenceDiagram
    participant P as Process
    participant N as Namespace
    participant M as Mount client
    participant S as File server
    P->>N: walk / open / read
    N->>M: channel operation
    M->>S: 9P request
    S-->>M: 9P reply
    M-->>P: handle, bytes, or pages
    Note over P,S: The process sees files, while transport and storage stay behind the namespace
```

PAQFS supplies the early boot filesystem without requiring a writable disk. Configured systems can move onto a persistent Fossil/Venti root through `r9-bootstrap` and `r9-rebuild`.

## Quick development commands

```sh
nix develop
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test-9p
cargo xtask test-user
```

See [Development with Nix](development/nix.md) for supported hosts, boot apps, image construction, venues, and experimentation. The root [README](../README.md) retains the concise quick start and release/image instructions.
