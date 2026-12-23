# Orange Pi 5 Pro GPU/display/NPU P0 verification log

**Date:** 2026-12-23
**Program:** [README.md](README.md) · **P0 status:** [STATUS.md](STATUS.md)

Host tests prove the portable cores and configuration plumbing only. They do
not establish hardware completion. Physical Orange Pi 5 Pro evidence is
required for final completion and is recorded separately below; every physical
entry is currently **pending**.

## Verification protocol

For every phase, including P0:

1. Commit RED tests first.
2. Implement the tracer.
3. Expand to the phase's complete positive and negative test matrix.
4. Run relevant host tests twice from clean worktrees.
5. Run, as applicable:

   ```text
   nix develop -c cargo xtask check
   nix develop -c cargo xtask clippy
   nix develop -c cargo xtask test
   nix develop -c cargo xtask test-9p
   nix develop -c cargo xtask test-user
   git diff --check
   ```

6. Run affected standalone crate tests for `drivers`, `port`, `r9-gpui`, and
   `r9-infer`.
7. Run the Orange Pi build with each relevant feature independently enabled
   and with all new features disabled. Check that unwanted drivers are absent
   from the ELF.
8. Document new unsafe sites in `UNSAFE-AUDIT.md` and update `HowItWorks.md`
   when behavior lands.
9. Record physical Orange Pi evidence separately from host mocks, including
   monitor model/EDID, mode, kernel config, firmware hash, and test outcome.
10. Obtain required owner approval for `port/src` changes before integration.
    Do not push without explicit approval.

P0 specifics:

- All six accelerator flags (`drv-mali`, `drv-vop2`, `drv-rockchip-hdmi`,
  `drv-rockchip-dp`, `drv-lt8711uxd`, `drv-rknn`) must build independently and
  all-off must preserve SimpleFB with no accelerator drivers in the ELF.
- Negative NPU isolation tests must construct drawing/render/present/scanout/
  blit/`bind-gpu`/mode/EDID/damage requests and prove they fail; directory
  absence alone is not sufficient.
- `#G/npu` must have no presenter or `devdraw` hook, no Venus capsets or VirtIO
  packet emulation, and no migration format.
- FDT inventory tests must prove phandle resolution without MMIO access or
  hardware enablement.
- Firmware packaging must prove the pinned SHA-256 and include the Arm EULA,
  with no `libmali` or `librknnrt` redistribution.

## Host-side verification log

Documentation workstream results are filled in for this branch. Code
workstream rows are placeholders until their owning worktree/integration lead
runs them; no unrun test is marked passing.

| ID | Scope | Command / check | Result | Date | Notes |
|---|---|---|---|---|---|
| P0-DOCS-1 | Documentation/audit workstream | `git diff --check` | PASS | 2026-12-23 | `feat/opi-p0-docs`; no Rust code or tests changed in this workstream |
| P0-REG-1 | Registry and feature flags | `cargo test -p drivers`; `r9-nixcfg` hardware tests; feature-independence builds | Pending integration | — | Owning worktree `feat/opi-p0-registry`; record commit IDs and two clean passes when run |
| P0-FW-1 | Firmware packaging | Pinned SHA-256 check, EULA presence, no `libmali`/`librknnrt` check | Pending integration | — | Owning worktree `feat/opi-p0-firmware` |
| P0-FDT-1 | FDT accelerator inventory | `drivers` `rk3588_accel` tests; read-only/no-MMIO proof | Pending integration | — | Owning worktree `feat/opi-p0-fdt` |
| P0-NS-1 | Namespace and NPU isolation | `port` namespace/isolation tests; constructed forbidden NPU request tests | Pending integration | — | Owning worktree `feat/opi-p0-namespace`; requires owner `port/src` diff approval before landing |
| P0-HOST-1 | Full P0 host gate | `cargo xtask check`, `clippy`, `test`, `test-9p`, `test-user`; standalone `drivers`, `port`, `r9-gpui`, `r9-infer` tests | Pending integration | — | Must run twice from clean worktrees after P0 integration |
| P0-BUILD-1 | Orange Pi build matrix | Each accelerator flag independently on; all-off; ELF absence check | Pending integration | — | All-off must keep SimpleFB and omit unwanted accelerator drivers |
| P0-AUDIT-1 | Unsafe audit | Measured unsafe inventory for landed P0 code | Pending integration | — | Expected zero new `drivers/` or `port/` unsafe sites; `UNSAFE-AUDIT.md` untouched in docs workstream |
| P0-PHYS-1 | Physical Orange Pi 5 Pro | Full physical evidence set | Pending physical | — | No hardware run recorded; host mocks do not satisfy this entry |

## Physical Orange Pi 5 Pro evidence

All rows are **pending / physical**: no physical hardware evidence has been
recorded. Host-side results cannot fill these fields.

| Area | Monitor model / EDID | Mode | Kernel config | Firmware hash | Test outcome |
|---|---|---|---|---|---|
| P0 SimpleFB fallback / all-off | Pending / physical | Pending / physical | Pending — all-off Orange Pi build | N/A (no CSF load) | Pending / physical |
| P1 Native HDMI CPU scanout | Pending / physical | Pending — 1920x1080@60 initial; 1440p/4K supported | Pending — VOP2 + HDMI QP/HDPTX enabled | N/A (do not initialize Mali in P1) | Pending / physical |
| P2 Mali CSF and native rendering | Pending / physical | Pending / physical | Pending — Mali/Panthor enabled | Pending — `mali_csffw.bin` pinned SHA-256 | Pending / physical |
| P3 Render/present and rio composition | Pending / physical | Pending / physical | Pending — Mali + VOP2 + HDMI QP/HDPTX enabled | Pending — `mali_csffw.bin` pinned SHA-256 | Pending / physical |
| P4 Secondary HDMI and recovery | Pending / physical | Pending / physical | Pending — DP TX + LT8711UXD enabled | Pending — `mali_csffw.bin` pinned SHA-256 | Pending / physical |
| P5 Compute-only NPU | Pending / physical | N/A (compute only; no display output) | Pending — RKNN/NPU feature enabled | Pending — no separate NPU firmware identified | Pending / physical |

Physical evidence must also record the exact kernel config/commit, monitor
model and EDID details, selected mode/timing, the loaded CSF firmware hash
where applicable, and the observed pass/fail outcome per acceptance gate.

## Final report fields

The P0 handoff requires a final report containing:

- Phase/task status and commit IDs.
- Files changed and integration conflicts resolved.
- Tests run and results, including two clean-worktree passes.
- Physical hardware evidence and monitor/EDID details.
- Owner approvals received.
- Any remaining venue-only or hardware-pending work.

At the time of this log, owner approvals received: **none for P0**. Physical
hardware evidence: **pending**.
