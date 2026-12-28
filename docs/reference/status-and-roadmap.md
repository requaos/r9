# Current status and roadmap

> **Status:** Current baseline with explicitly separate unmerged work.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c` and `.planning/REQUIREMENTS.md`.

r9's broad architecture is implemented, but completion is not uniform across requirements, architectures, or evidence venues. This page distinguishes those axes rather than assigning one project-wide “done” label.

## Established foundations

- The Rust kernel boots on aarch64 and x86_64, with SMP, per-CPU scheduling, demand loading, reclaim, swap, large pages, and architecture-specific verification.
- `libstd_r9` supports native Rust `std` programs as static ELF64 binaries. Track P replaced the Harvey userland inventory and the in-repo Harvey cutover is complete.
- Native self-hosting is proven on aarch64: native `rustc`, `rust-lld`, Clang/LLVM, r9 rebuilding its own kernel and userland, booting the result to rio, and Stage-1 and Stage-2 `rustc` producing identical `rhello` binaries. See [Self-hosting](../development/self-hosting.md).
- The mesh stack includes authenticated 9P2000.aead sessions, discovery, enrollment, domain administration, leases, unions, export/mount paths, RBAC/quota, Roads components, and telemetry. Evidence varies by subsystem and venue.
- Fossil and Venti provide persistent storage, including the disk-backed Venti index and persistent Fossil root boot. PAQFS remains the early-boot archive.
- Native rio/GPUI, desktop configuration, r9term, modern rc/Starship, and host-tested ornament/telemetry implementations exist.

## Partial or venue-limited work

| Area | Current boundary |
|---|---|
| x86_64 self-hosting | ELF/parity evidence and q35 gates exist, but not every symmetric live gate has recorded x86_64-linux execution. |
| Storage scale | `STOR-09`, `STOR-11`, and `STOR-12` still require the manual very-large-store venue; host and smaller-scale evidence does not close them. |
| Permission suites | `PERM-01` through `PERM-05` remain pending in the requirements ledger. |
| Graphics | `GFX-05` remains pending because the pinned QEMU lacks the required `virtio-gpu-gl-pci` venue path. |
| Harvey archive | In-repo retirement is complete; archiving the external upstream Harvey repository remains an owner action (`RETIRE-05`). |
| AEAD resilience | The program is integrated in this baseline, but feature bits remain default-disabled and several q35, multi-node, NVMe, and hardware evidence legs remain open. P6B shared-file reconstruction needs a separately locked specification. |
| Rio and telemetry | Host and selected aarch64 QEMU evidence exists; symmetric x86_64, full shaping/display, and physical gates remain separate. |
| Datacenter work | `SITE-01`, `OBIN-01`, and `TELE-01` remain pending. |

## Active work outside this baseline

Two efforts are intentionally not represented as merged results:

- **Minimega bring-up:** proceeding in separate `feat/minimega-*` worktrees. The baseline planning package still records no unified runner, native RON/gob transport, or executed r9 minimega scenario. See the [experiment catalog](../experiments/minimega/README.md).
- **Orange Pi 5 Pro physical bring-up:** proceeding on an external x86_64 Linux host. The baseline contains host-integrated, default-off accelerator scaffolding and driver cores, but no completed physical gates. See [Hardware platforms](../architecture/hardware.md).

These efforts must be rebased or merged independently. The wiki should be updated from their resulting code and verification records, not from anticipated outcomes.

## Next integration and evidence priorities

1. Preserve independent minimega and Orange Pi bring-up histories and merge them only through their own acceptance gates.
2. Close remaining symmetric x86_64 live evidence where a suitable Linux venue is available.
3. Run the manual large-store gate only on a venue that can genuinely back its image; do not weaken its read-back requirements.
4. Implement and execute the permission suites through the canonical experiment registry rather than creating parallel scenario IDs.
5. Complete outstanding AEAD venue evidence before enabling default feature policy; specify P6B separately.
6. Advance datacenter discovery, general binary producers, and Telescope through their own plans.
7. Keep the generated Nix option reference synchronized with the schema and regenerate it when parity checks identify drift.

## Reading the requirements ledger

`.planning/REQUIREMENTS.md` is the best compact requirement-level status source in this baseline, but its prose can still be time-specific. `.planning/ROADMAP.md` contains older phase summaries, and `.planning/STATE.md` is append-only execution history. Use current code and event-specific verification records to resolve disagreements.

For implementation history, use the [development timeline](../history/timeline.md). For the rules used on every page, see the [documentation guide](../development/documentation.md).
