# Current status and roadmap

> **Status:** Current baseline with explicitly separate unmerged work.
> **Verified against:** 2026-12-28 canonical mesh and RBAC cutover source, the full-parity export/rexec continuation source, and its recorded host verification.
> **Scope:** Current implementation and evidence boundaries, not a planning status dashboard.

r9's broad architecture is implemented, but completion is not uniform across subsystems, architectures, or evidence venues. This page distinguishes those axes rather than assigning one project-wide “done” label.

## Established foundations

- The Rust kernel boots on aarch64 and x86_64, with SMP, per-CPU scheduling, demand loading, reclaim, swap, large pages, and architecture-specific verification.
- `libstd_r9` supports native Rust `std` programs as static ELF64 binaries. The native Rust replacement of Harvey kernel devices and userland is complete, and the in-repo Harvey checkout is retired.
- Native self-hosting is proven on aarch64: native `rustc`, `rust-lld`, Clang/LLVM, r9 rebuilding its own kernel and userland, booting the result to rio, and Stage-1 and Stage-2 `rustc` producing identical `rhello` binaries. See [Self-hosting](../development/self-hosting.md).
- The mesh stack has one canonical pre-beta implementation: full-width identity certificates, credentials, directories, CRLs, and grants; canonical enrollment formats (`R9ENROL\0`, `R9QR\0`, `r9enroll://`, `R9POP\0\0\0`) and offline file-plus-verification-QR provisioning; segmented Noise transport and protected `mesh_id` Factotum profiles; canonical `MeshBeacon`/`R9BEACON` discovery with full-width `IdSet64` admission; unified full-width `R9RBAC\0\0` policy with quotas; and canonical 9P2000.aead sessions, domain administration, leases, unions, writable arbitrary-root export/mount/rebind, canonical `rx`/`rexexec`, Roads components, and telemetry. Retired and interim encodings are rejected without fallback.
- Fossil and Venti provide persistent storage, including the disk-backed Venti index and persistent Fossil root boot. PAQFS remains the early-boot archive.
- Native rio/GPUI, desktop configuration, r9term, modern rc/Starship, and host-tested ornament/telemetry implementations exist.

### Canonical mesh and RBAC evidence boundaries

| Venue | Current boundary |
|---|---|
| **Host** | Canonical set/identity vectors, credential/directory/CRL/login/beacon codecs, Noise/grant/transport and migration wire suites, unified RBAC codec/membership/quota evaluation, issuance, offline enrollment and guided provisioning, domctl, Factotum, and desktop host paths, and Nix/r9-nixcfg parity suites pass on the canonical implementation, including explicit old-format rejection tests. Full-parity export/rexec host suites also pass (recorded counts: `port --lib` 723, `certified_export_parity` 28, `exportfs_multi_client` 28, focused RBAC/quota/lease suites 58, `meshsession` 36, `cpusrv` 51+5, `nettools` 227, plus focused `r9-nixcfg`/`nixcfg-parity`/`meshsetup`/`r9-rebuild`/`inst` checks). The dedicated host loopback gate `gates/mesh/canonical-export-rexec-clients.sh` was created and run on 2026-12-28 and passed: fresh canonical fixtures and every selected suite passed (port `mesh::certified` 19, `certified_export_parity` 28, `exportfs_multi_client` 28, meshsession stream 9, nettools listen 15 and exec 8, `rexec_parity` 26, cpusrv admission 25), ending with `ALL STAGES PASS`. Android FFI host tests pass; the Android Kotlin client has not been host-compiled and no Kotlin host-build evidence is recorded. |
| **Composed** | Host-composed provisioning, fixture, and installer seams exercise canonical artifacts where tested. Full composed image and acceptance flows against canonical enrollment and discovery artifacts have not been re-run. |
| **QEMU** | Canonical discovery and two-guest QEMU gates have not been executed against the canonical beacon/enrollment artifacts. The canonical export/rexec two-guest gate `nix run .#boot-r9-canonical-export-rexec-x64` is created and registered in `flake.nix` but unrun. Earlier QEMU discovery results belong to retired formats and are not carried forward. Self-hosting QEMU results are separate and remain recorded on the [self-hosting page](../development/self-hosting.md). |
| **Minimega** | No native minimega scenario has been run against canonical mesh, RBAC, export, or rexec artifacts; native RON/gob minimega orchestration remains separate unmerged work. |
| **Physical** | No physical-board run is claimed for canonical mesh, enrollment, discovery, RBAC, export/rexec, or guided provisioning; hardware acceptance remains pending. |

The full-parity export and remote-exec work is implemented on the canonical stack and replaces the earlier owner-review limitations. `#m/ctl export` requires an explicit arbitrary `root=`, ordered single-instance `mode=ro|rw` (default `ro`) and `telemetry=none|mesh` (default `none`), and reconstructs a fresh mapped-user namespace from a provenance-backed `NamespaceBlueprint`; `ChanVfs` keys mutable state by export FID with a backend identity of `(dev, devno, qid.path)`, supports writable create/remove/wstat/directory/sync/stream operations with union/mount-aware walks and `RenameGate`-coordinated cross-connection rename/scope transitions, and runs under a persistent bounded 32-connection listener sharing authority-scoped quota/lease registries, successor/revocation linearization, and detached-session resume selectors with `mount`/`rebind` continuity. `rx`/`rexexec` use canonical protected-profile raw transport on TCP 17009 with `Service::Rexec`, `cpu_access`, the existing sealed CMD/STDIN/STDOUT/STDERR/EXIT record grammar and 64 KiB bound, a fixed mapped service account without `capuse`, per-call `newns(mapped_user)`/`RFNOLEGACY`, listener supervision with fd-2 isolation, and mandatory server publication/CRL guards. The owner direction requiring this work postdates the canonical cutover's legacy deletion and execution record; it does not retroactively authorize that deletion, and no legacy seam, decoder, account switch, alias, or fallback was restored. See [CPU service](../mesh/cpu-service.md) and the [frozen contract addendum §9](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md).

## Partial or venue-limited work

| Area | Current boundary |
|---|---|
| Export/mount/rebind | Full-parity canonical implementation is host-tested as recorded above. Remaining evidence limits: the host loopback gate passed; the QEMU two-guest gate is created but unrun; minimega and physical venues are unrun; final owner review is pending. |
| `rx`/`rexexec` | Canonical protected-profile implementation is host-tested on TCP 17009 as recorded above. Remaining evidence limits: the host loopback gate passed; the QEMU two-guest, minimega, and physical venues are unrun; no independent client CRL guard is claimed; final owner review is pending. |
| x86_64 self-hosting | ELF/parity evidence and q35 gates exist, but not every symmetric live gate has recorded x86_64-linux execution. |
| Storage scale | Very-large-store addressing and read-back, names and paths beyond 2048 characters, and large-directory live checks still require the manual venue; host checks and smaller-scale evidence do not close them. |
| Permission suites | The minimega permission scenario suites for file sharing, leases, federation, and mail/chat visibility remain pending; host tests do not close them. |
| Graphics | A hardware-rendered triangle in a rio window remains pending because the pinned QEMU lacks the required `virtio-gpu-gl-pci` venue path. |
| Harvey archive | In-repo retirement is complete; archiving the external upstream Harvey repository read-only remains an owner action. |
| Enrollment clients | Canonical offline enrollment, guided provisioning, and desktop/Factotum paths are host-tested. Online enrollment service/claim issuance and bundle verification are host-tested, but no live gateway handshake or production HTTP enrollment-server venue is claimed, online client profile selection remains tracked integration work, and the Android Kotlin client is not host-compiled; physical Android/camera runs remain pending. |
| AEAD resilience | The program is integrated in this baseline, but feature bits remain default-disabled and several q35, multi-node, NVMe, and hardware evidence legs remain open. Shared-file reconstruction needs a separately locked specification. |
| Rio and telemetry | Host and selected aarch64 QEMU evidence exists; symmetric x86_64, full shaping/display, and physical gates remain separate. |
| Datacenter work | Multi-hop routed IPv6 site-local discovery, aligned binary structured views, and Telescope full-text indexing remain pending. |

## Active work outside this baseline

Two efforts are intentionally not represented as merged results:

- **Minimega bring-up:** proceeding in separate `feat/minimega-*` worktrees. The baseline planning package still records no unified runner, native RON/gob transport, or executed r9 minimega scenario. See the [experiment catalog](../experiments/minimega/README.md).
- **Orange Pi 5 Pro physical bring-up:** proceeding on an external x86_64 Linux host. The baseline contains host-integrated, default-off accelerator scaffolding and driver cores, but no completed physical gates. See [Hardware platforms](../architecture/hardware.md).

These efforts must be rebased or merged independently. The wiki should be updated from their resulting code and verification records, not from anticipated outcomes.

## Next integration and evidence priorities

1. Preserve independent minimega and Orange Pi bring-up histories and merge them only through their own acceptance gates.
2. Run the canonical composed and QEMU discovery/two-guest gates against canonical beacon and enrollment artifacts, including the created canonical export/rexec two-guest gate, then record host, composed, QEMU, minimega, and physical boundaries separately.
3. Close remaining symmetric x86_64 live evidence where a suitable Linux venue is available.
4. Run the manual large-store gate only on a venue that can genuinely back its image; do not weaken its read-back requirements.
5. Execute the permission suites through the canonical experiment registry rather than creating parallel scenario IDs.
6. Complete outstanding AEAD venue evidence before enabling default feature policy; specify shared-file reconstruction separately.
7. Advance datacenter discovery, general binary producers, and Telescope through their own plans.
8. Keep the generated Nix option reference synchronized with the schema and regenerate it when parity checks identify drift.
9. Hold final owner review of the full-parity implementation and evidence now that the canonical export/rexec host loopback gate passes, before commit, push, or wiki publication.

## Proposed, unscheduled programs

- **NixOS/r9sl media and rio window mobility — Planning only.** The [program outline](../../.planning/media-mobility/OUTLINE.md) is proposed and unscheduled; it claims no media-program implementation or execution evidence and has no GSD phase or requirement allocation. The [dependency and ownership register](../../.planning/media-mobility/DEPENDENCIES.md) is authoritative for plan overlaps and component ownership. This is neither active work outside the baseline nor a next integration priority until separately scheduled.

## Reading the requirements ledger

The [requirements ledger](../../.planning/REQUIREMENTS.md) is the best compact requirement-level status source in this baseline, but its prose can still be time-specific. The roadmap contains older milestone summaries, and the state file is append-only execution history. Use current code and event-specific verification records to resolve disagreements. For canonical mesh/RBAC cutover commands and venue boundaries, see the [cutover execution record](../../.planning/CANONICAL-MESH-RBAC-EXECUTION.md). The later full-parity owner direction and frozen interface rules are in the [full-parity plan](../../.planning/CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md) and [contract addendum §9](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md).

For implementation history, use the [development timeline](../history/timeline.md). For the rules used on every page, see the [documentation guide](../development/documentation.md).
