# Phase M.7: `#V` (`r9SL`) Hardware EPT/Stage-2 Dirty Tracking, vCPU Quiescence & Seamless Linux Wayland MicroVM Live Migration

> **Media-mobility alignment (2026-12-29):** The NixOS/r9sl vertical playback program is coordinated by `.planning/media-mobility/OUTLINE.md` and `DEPENDENCIES.md`. Its first path uses software Wayland SHM and a read-only Linux `.L` store, so M.6/Venus and full v9fs/network continuity are not prerequisites. This M.7 document remains the broader VM-migration design, not current implementation evidence. Real `FsVmBackend`, device backends, P9/session reconstruction, authenticated transport, and independent destination recovery must pass the media program's explicit gates. Only the registered VM-migration owner edits shared migration code.
>
> **Dispatch status for the media program: NON-DISPATCHABLE.** Do not execute this M.7 plan directly. The dependency, mechanism, gate, and file-ownership replacements are enumerated in `.planning/media-mobility/DEPENDENCIES.md` §3 (“M.7 section-level supersession for this program”). Only V-prefixed assignments derived from the current outline/register are authorized.

* **Series:** ADR-008 (Rev 2) Live Migration & Mesh Cluster Verification — Phase M.7 of M.8
* **Date:** 2026-12-08
* **Status:** Ready for Implementation (`RED` $\to$ Implement $\to$ `2x GREEN` on `x86_64` & `aarch64`)
* **Depends On:**
  * **Phase M.1 & M.2:** `r9-cc` out-of-band harness + `port/src/migration_wire.rs` (`DirtyMapHeader`, `DirtyDomain::VmGuestPhys`, `VmStateHeader`)
  * **Phase M.3, M.4 & M.5:** `#p` `SG_SHARED` process migration, `Treclaim(LIVE_SWAP)` on `MeshLane::Control`, and `migd` + `ds/src/aead_pager.rs` zero-copy lazy `#PF` target staging
  * **Phase M.6:** `#G` (`port/src/devgpu.rs` `GpuResRemapTable` + `r9-gpui` / `rio` `ExternalVenusSurface` local $\leftrightarrow$ remote `Tstream` damage fallback)
  * **Phase VM.1..4 (`r9SL`):** `port/src/devvm.rs` (`#V` `/dev/vm`), `port/src/vmm.rs`, `{x86_64,aarch64}/src/vmm.rs`, `port/src/legacy_9p.rs` (`CHAN_UNTRUSTED_WIRE`), `user/r9sl/`, and guest `r9-waybridge`
* **Unlocks:**
  * Transparent live migration of running **`r9SL` Linux microVMs** (`cpu01` $\to$ `cpu02`) with **zero guest kernel modifications**, unbroken `/mnt/r9` `v9fs` & `/n/linux` mounts, preserved `RFNOLEGACY` host containment, and uninterrupted per-window Linux Wayland apps (Firefox, VS Code) inside `term01`'s `rio` GPUI desktop
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, zero `ioctl`/`mmap`, `#![no_std]` + `#![forbid(unsafe_code)]` in `port/` & `ds/`, symmetric `x86_64` + `aarch64` hypervisor parity with `riscv64` stubbed `Enodev`, 1:1 `UNSAFE-AUDIT.md` lockstep for VMX/SVM/EL2 `unsafe` blocks, **owner diff review required on `port/src/{vmm.rs,devvm.rs}`**)

---

## 1. Architectural Insight: Why `r9SL` Live Migration Is Uniquely Clean in Plan r9

In monolithic virtualization stacks (QEMU/KVM + `libvirt`), live VM migration is a 100,000-line subsystem completely divorced from host process migration because guest RAM (`KVM_MEM_LOG_DIRTY_PAGES` `ioctl`), VirtIO device models, `vhost-user` sockets, and remote display servers (`SPICE` / `RDP`) each invent separate migration protocols.

In **Plan r9**, the **Plan r9 Subsystem for Linux (`r9SL`)** (`user/r9sl`) is *already* an ordinary pure-Rust `libstd_r9` userspace process whose 4 GB guest physical RAM is mapped into its own address space via `segattach(SG_SHARED, mem_fd, 0x1_0000_0000, 4GB)`:

1. **VirtIO Device Queues Move Automatically Inside `user/r9sl`'s Process Heap:**
   Because `user/r9sl` implements `virtio-net`, `virtio-blk`, `virtio-9p`, `virtio-gpu`, `virtio-input`, and `virtio-vsock` in safe Rust userspace memory, Phase M.3 + M.5's standard `/proc/<r9sl_pid>/dirty` pre-copy moves **100% of VirtIO ring indices, `virtio-9p` FID translation maps, and `virtio-vsock` stream states automatically**!
2. **Bidirectional 9P Storage Moves via Phase M.4 `Treclaim(LIVE_SWAP)`:**
   * **Host $\to$ Guest (`/mnt/r9` `v9fs`):** `user/r9sl` translates guest `9P2000.L` FIDs (`port/src/legacy_9p.rs`) onto host `9P2000.aead` `StatefulHandle`s and `StatelessCapV2` tokens. When `migd` swaps `user/r9sl`'s `Fgrp` onto `cpu02` via `Treclaim(LIVE_SWAP)`, the Linux guest kernel sees **zero `v9fs` disconnect or stale file handles**!
   * **Guest $\to$ Host (`/n/linux` over `/srv/r9sl_vsock`):** Channels mounted from the Linux guest remain tagged `CHAN_UNTRUSTED_WIRE`, preserving `rfork(RFNOLEGACY)` isolation across nodes so hardened host processes (`factotum`, `chat-rs`) on `cpu02` still refuse guest-originated channels with `Eperm`.
3. **Seamless Wayland Windows (`r9-waybridge` $\leftrightarrow$ `rio`) Move via Phase M.6 `#G`:**
   Each Linux `xdg_toplevel` window allocated by `user/r9sl` under `/dev/wsys/<win_id>` uses the exact same `#G` `GpuResRemapTable` and `rio` `ExternalVenusSurface` (`LocalZeroCopyVram` $\leftrightarrow$ `RemoteAeadDamageStream`) machinery landed in Phase M.6!

### The Only Two Kernel Additions Needed in `#V` (`port/src/devvm.rs`)
Why isn't `/proc/<r9sl_pid>/dirty` (host stage-1 PTE dirty bits) sufficient by itself for guest RAM?
Because while vCPU threads execute inside guest non-root mode (`VMMLAUNCH`/`VMRESUME` on `x86_64`, EL1 under EL2 Stage-2 on `aarch64`), guest stores traverse the hardware **Nested / Stage-2 MMU** (`EPT`/`NPT` on `x86_64`; `VTTBR_EL2` Stage-2 tables on `aarch64`)—**not** `user/r9sl`'s host Stage-1 `CR3` / `TTBR0_EL1` page tables!

Phase M.7 closes that exact hardware gap cleanly with zero new syscalls:
1. **Hardware EPT / Stage-2 Dirty-Bit Harvesting (`/dev/vm/<id>/dirty`):** Emits Phase M.2's exact `DirtyMapHeader` (`DirtyDomain::VmGuestPhys = 2`) + `RoaringContainer` stream of dirty 4 KiB Guest Physical Address frames (`gpa >> 12`), OR-merged by `migd` with `user/r9sl`'s host `SG_SHARED` VMM DMA writes!
2. **Synchronous vCPU Quiescence & Architectural Timer/IRQ Snapshot (`vcpu pause all` + `VmStateHeader` in `/dev/vm/<id>/regs`):** Forces an immediate host VM-exit IPI across all running vCPUs, drains pending `/dev/vm/<id>/wait` events, snapshots virtual interrupt controller state (`LAPIC/IOAPIC` on `x86_64`; `VGICv3` on `aarch64`), and preserves monotonic guest virtual timer offsets (`TSC_OFFSET` / `CNTVOFF_EL2`) so the Linux guest kernel observes **zero clock jump or RCU stall** on resume!

```text
====================================================================================================
              PHASE M.7 LIVE `r9SL` MICROVM MIGRATION (`cpu01` -> `cpu02`)
====================================================================================================

  Source Node (`cpu01`)                                    Target Node (`cpu02`)
  ─────────────────────                                    ─────────────────────
  [Linux Guest (Unmodified bzImage / Image)]               [Restored Linux Guest (EL1 / Ring 0..3)]
   • Apps (Firefox / cargo), r9-waybridge, v9fs             • Zero v9fs drop, 0 clock jump, Wayland
        │  Hardware EPT / Stage-2 (4 GB SG_SHARED)            ▲  Lazy Stage-2 #PF -> aead_fault.rs!
        ▼                                                     │
  [Kernel #V: port/src/devvm.rs]                           [Kernel #V: port/src/devvm.rs]
   • ctl: "trackdirty start" (Arms EPT D-bit / S2 RO)       • Allocates /dev/vm/clone -> <id'>
   • /dev/vm/<id>/dirty ("R9DIRTY1", VmGuestPhys=2)         • Binds SG_SHARED to ds/aead_pager.rs
   • ctl: "vcpu pause all" (Host-Exit IPI + INVEPT/TLBI)    • Loads /dev/vm/<id'>/regs ("R9VMSNP1":
   • /dev/vm/<id>/regs ("R9VMSNP1": vCPUs + IRQ + Timer)      vCPUs + LAPIC/VGICv3 + TSC/CNTVOFF)
        │                                                     ▲
  [Userspace VMM: user/r9sl + migd]                        [Userspace VMM: user/r9sl + migd]
   • migd unions (#p SG_SHARED dirty | #V GPA dirty) ─────► • Stages 4KB BulkPage frames once!
   • Freezes #V ("vcpu pause all") -> #G -> #p              • Replays #G R9VENUS1 + Treclaim Fgrp
   • Preserves CHAN_UNTRUSTED_WIRE & RFNOLEGACY             • Rebinds rio ExternalVenusSurface
```

---

## 2. `#V` Synthetic File & Trait Extensions (`port/src/vmm.rs` & `port/src/devvm.rs`)

### 2.1 Synthetic File Surface (`/dev/vm/<id>/...`)

Zero syscalls or `ioctl`s are added. `#V` adds one `EXT_OBINARY` synthetic file (`dirty`) and four ASCII control verbs on `/dev/vm/<id>/ctl`:

| Synthetic File / Verb | Mode | Semantics |
|---|---|---|
| `ctl`: `trackdirty start` | `0o200` | Demotes any 2 MiB EPT/Stage-2 guest RAM block mappings into 512 $\times$ 4 KiB leaf descriptors, arms hardware dirty tracking (`EPT` bit 9 / `NPT` bit 6 on `x86_64`; `S2AP` write-protect + `S2_SW_DIRTY` / `S2_DBM` on `aarch64`), and executes a synchronous `INVEPT` / `TLBI IPAS2E1IS` + host-exit IPI barrier across active vCPU physical cores. |
| `ctl`: `trackdirty stop` | `0o200` | Disarms dirty tracking on migration abort/rollback. |
| `ctl`: `vcpu pause all` | `0o200` | Atomically transitions container to `VmMigState::Pausing`, asserts an immediate host-preemption IPI (`VECTOR_VMM_KICK` / `SGI_VMM_KICK`) to every physical CPU currently inside `VirtualCpu::run()`, waits until `running_vcpus == 0`, latches monotonic guest virtual clock elapsed ticks (`TSC` / `CNTPCT_EL0`), and transitions to `VmMigState::Paused`. |
| `ctl`: `vcpu resume all` | `0o200` | Recomputes host-relative `TSC_OFFSET` / `CNTVOFF_EL2` from the restored monotonic guest clock tick so guest time advances seamlessly from the exact pause instant, clears `VmMigState::Paused`, and wakes parked `user/r9sl` vCPU runner threads! |
| `/dev/vm/<id>/dirty` | `0o400` | **Requires `EXT_OBINARY`.** Atomically harvests and clears EPT/Stage-2 dirty bits across mapped guest RAM slots, executes a synchronous `INVEPT` / `TLBI IPAS2E1IS` + remote vCPU core kick barrier *before* returning, and emits Phase M.2's `DirtyMapHeader` (`DirtyDomain::VmGuestPhys`, `*b"R9DIRTY1"`) + `DirtySegmentDesc[]` + `RoaringContainer[]` indexed by `gpa_page = gpa >> 12`. |
| `/dev/vm/<id>/regs` | `0o660` | **Extended for `VmMigState::Paused` + `EXT_OBINARY`:** Reading from offset `0` while `Paused` emits Phase M.2's 64-byte `VmStateHeader` (`*b"R9VMSNP1"`) followed by `vcpu_count` architectural vCPU + system CSR records (`vcpu_blob_bytes`, 8B-aligned) and the in-kernel virtual interrupt controller snapshot (`irqchip_blob_bytes`, 8B-aligned). Writing while `Paused` validates `VmStateHeader` and restores all vCPUs, virtual IRQ lines, and virtual timer offsets atomically. |

---

### 2.2 Safe Hypervisor Migration Traits (`port/src/vmm.rs` — `#![forbid(unsafe_code)]`)

> **Standing Rule Reminder:** Because `port/src/vmm.rs` and `port/src/devvm.rs` reside inside `port/src/`, all code enforces `#![no_std]` and `#![forbid(unsafe_code)]` and **requires explicit owner diff review** before landing. `riscv64/src/vmm.rs` implements a 15-line `Err(Error::Enodev)` stub per the Rev 2 `x86_64`/`aarch64` parity freeze.

```rust
// port/src/vmm.rs (Phase M.7 Additions to Safe Hardware Virtualization Traits)
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use crate::error::{Error, Result};
use crate::migration_wire::{MigArch, VmStateHeader};
use crate::proc_mig::DirtyPageSink;

/// Contiguous Guest Physical Address (`GPA`) memory slot (`gpa_base_page = gpa >> 12`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GpaSlotRange {
    pub slot_id: u16,
    pub base_gpa_page: u64,
    pub page_count: u64,
    pub read_only: bool,
}

/// Extended safe trait on `GuestAddressSpace` (`EPT`/`NPT` on `x86_64`, `Stage-2` on `aarch64`)
/// supporting iterative pre-copy dirty harvesting and lazy `#PF` target frame population.
pub trait GuestDirtyTrackingOps: Send + Sync {
    /// Returns `MigArch::X86_64` or `MigArch::Aarch64` (`Err(Error::Enodev)` on frozen `riscv64`).
    fn mig_arch(&self) -> Result<MigArch>;

    /// Splits 2 MiB EPT/Stage-2 RAM blocks into 4 KiB leaf descriptors and arms dirty tracking,
    /// synchronizing across `active_vcpu_pcpus_mask` before returning.
    fn arm_gpa_dirty_tracking(
        &self,
        slots: &[GpaSlotRange],
        active_vcpu_pcpus_mask: u64,
    ) -> Result<()>;

    /// Atomically tests and clears hardware EPT/Stage-2 dirty bits across writable `slots`,
    /// pushing dirty `gpa_page = gpa >> 12` indices into `sink`.
    ///
    /// MUST execute `INVEPT` (`x86_64`) or `TLBI IPAS2E1IS` + `DSB ISH` (`aarch64`) and complete
    /// a synchronous host-kick ACK barrier across `active_vcpu_pcpus_mask` before returning!
    fn harvest_and_clear_gpa_dirty(
        &self,
        slots: &[GpaSlotRange],
        active_vcpu_pcpus_mask: u64,
        sink: &mut dyn DirtyPageSink,
    ) -> Result<u64>;

    /// Disarms GPA dirty tracking on rollback/abort.
    fn disarm_gpa_dirty_tracking(
        &self,
        slots: &[GpaSlotRange],
        active_vcpu_pcpus_mask: u64,
    ) -> Result<()>;
}

/// Architectural snapshot serialization on a `Paused` VM container.
pub trait VmArchSnapshotOps: Send + Sync {
    /// Captures monotonic guest virtual timer reading (`guest_tsc` on `x86_64`,
    /// `CNTPCT_EL0 - CNTVOFF_EL2` on `aarch64`) at the instant `vcpu pause all` completes.
    fn capture_paused_guest_clock(&self) -> u64;

    /// Reconstructs host-relative `TSC_OFFSET` / `CNTVOFF_EL2` on `NodeId_B` from the saved
    /// `guest_clock_ticks` so guest `CLOCK_MONOTONIC` advances with zero backward/forward jump!
    fn restore_paused_guest_clock(&mut self, saved_guest_clock_ticks: u64);

    /// Serializes all `vcpu_count` vCPU register + system CSR frames (8-byte aligned).
    fn save_all_vcpus_binary(&self, out: &mut Vec<u8>) -> Result<()>;

    /// Restores all `vcpu_count` vCPU register + system CSR frames while `Paused`.
    fn load_all_vcpus_binary(&mut self, vcpu_count: u16, src: &[u8]) -> Result<()>;

    /// Serializes in-kernel virtual IRQ controller state (`LAPIC+IOAPIC` or `VGICv3`, 8B-aligned).
    fn save_irqchip_binary(&self, out: &mut Vec<u8>) -> Result<u16>;

    /// Restores in-kernel virtual IRQ controller state after verifying `irqchip_kind`.
    fn load_irqchip_binary(&mut self, irqchip_kind: u16, src: &[u8]) -> Result<()>;
}
```

### 2.3 Safe `#V` Snapshot & Dirty Stream Builder (`port/src/devvm.rs`)

```rust
// port/src/devvm.rs (Phase M.7 Migration Snapshot & Dirty Serialization Excerpt)
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::error::{Error, Result};
use crate::migration_wire::{
    DirtyDomain, DirtyMapHeader, DirtySegmentDesc, VmStateHeader,
    DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_FROZEN_FINAL, DIRTY_FLAG_HAS_SHARED_SEG,
    SEG_FLAG_READ, SEG_FLAG_SHARED, SEG_FLAG_WRITE,
};
use crate::proc_mig::RoaringDirtyAccumulator;
use crate::vmm::{GpaSlotRange, GuestDirtyTrackingOps, VmArchSnapshotOps};
use crate::wire_tlv_v2::VolatilityClass;

#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum VmMigState {
    Running = 0,
    Pausing = 1,
    Paused  = 2,
}

pub struct VmMigController {
    pub active_vcpu_pcpus: AtomicU64,
    pub running_vcpus: AtomicU32,
    pub dirty_generation: AtomicU32,
    pub pause_requested: AtomicBool,
    pub paused_guest_clock: AtomicU64,
}

impl VmMigController {
    pub const fn new() -> Self {
        Self {
            active_vcpu_pcpus: AtomicU64::new(0),
            running_vcpus: AtomicU32::new(0),
            dirty_generation: AtomicU32::new(0),
            pause_requested: AtomicBool::new(false),
            paused_guest_clock: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn is_quiesced(&self) -> bool {
        self.pause_requested.load(Ordering::Acquire)
            && self.running_vcpus.load(Ordering::Acquire) == 0
    }
}

/// Emits `/dev/vm/<id>/dirty` (`EXT_OBINARY`, `DirtyDomain::VmGuestPhys`).
pub fn build_vm_gpa_dirty_snapshot<G: GuestDirtyTrackingOps>(
    guest_space: &G,
    ctrl: &VmMigController,
    slots: &[GpaSlotRange],
) -> Result<Vec<u8>> {
    let arch = guest_space.mig_arch()?;
    let is_paused = ctrl.is_quiesced();

    let mut acc = RoaringDirtyAccumulator::new();
    let pcpu_mask = ctrl.active_vcpu_pcpus.load(Ordering::SeqCst);
    guest_space.harvest_and_clear_gpa_dirty(slots, pcpu_mask, &mut acc)?;

    let mut roaring_bytes = Vec::new();
    let container_count = acc.encode_containers(&mut roaring_bytes)?;
    let generation = ctrl.dirty_generation.fetch_add(1, Ordering::AcqRel) + 1;

    let mut flags = DIRTY_FLAG_CLEARED_ON_READ | DIRTY_FLAG_HAS_SHARED_SEG;
    if is_paused {
        flags |= DIRTY_FLAG_FROZEN_FINAL;
    }

    let hdr = DirtyMapHeader {
        arch,
        domain: DirtyDomain::VmGuestPhys,
        flags,
        generation,
        dirty_page_count: acc.total_dirty(),
        roaring_byte_len: roaring_bytes.len() as u32,
        proc_sec_flags: 0,
        mm_epoch: 1,
        segment_count: slots.len() as u16,
        container_count,
    };

    let seg_bytes = slots.len() * DirtySegmentDesc::LEN;
    let mut out = Vec::with_capacity(DirtyMapHeader::LEN + seg_bytes + roaring_bytes.len());
    out.resize(DirtyMapHeader::LEN + seg_bytes, 0);

    hdr.encode(&mut out[0..DirtyMapHeader::LEN])
        .map_err(|_| Error::Einval)?;

    for (i, slot) in slots.iter().enumerate() {
        let mut seg_flags = SEG_FLAG_READ | SEG_FLAG_SHARED;
        if !slot.read_only {
            seg_flags |= SEG_FLAG_WRITE;
        }
        let desc = DirtySegmentDesc {
            base_page: slot.base_gpa_page,
            page_count: slot.page_count,
            seg_flags,
            volatility: VolatilityClass::Volatile,
            backing_score: [0u8; 32],
        };
        let off = DirtyMapHeader::LEN + i * DirtySegmentDesc::LEN;
        desc.encode(&mut out[off..off + DirtySegmentDesc::LEN])
            .map_err(|_| Error::Einval)?;
    }

    out.extend_from_slice(&roaring_bytes);
    Ok(out)
}

/// Emits `/dev/vm/<id>/regs` (`EXT_OBINARY`, `VmStateHeader` `*b"R9VMSNP1"`) while `Paused`.
pub fn serialize_paused_vm_state<S: VmArchSnapshotOps>(
    arch: crate::migration_wire::MigArch,
    vcpu_count: u16,
    guest_ram_pages: u64,
    ctrl: &VmMigController,
    snap_ops: &S,
) -> Result<Vec<u8>> {
    if !ctrl.is_quiesced() {
        return Err(Error::Ebusy);
    }

    let mut vcpu_blob = Vec::new();
    snap_ops.save_all_vcpus_binary(&mut vcpu_blob)?;
    while (vcpu_blob.len() & 0x7) != 0 {
        vcpu_blob.push(0);
    }

    let mut irq_blob = Vec::new();
    let irqchip_kind = snap_ops.save_irqchip_binary(&mut irq_blob)?;
    while (irq_blob.len() & 0x7) != 0 {
        irq_blob.push(0);
    }

    let hdr = VmStateHeader {
        arch,
        vcpu_count,
        irqchip_kind,
        guest_ram_pages,
        tsc_or_cntvoff: ctrl.paused_guest_clock.load(Ordering::Acquire),
        vcpu_blob_bytes: vcpu_blob.len() as u32,
        irqchip_blob_bytes: irq_blob.len() as u32,
    };

    let mut out = Vec::with_capacity(VmStateHeader::LEN + vcpu_blob.len() + irq_blob.len());
    out.resize(VmStateHeader::LEN, 0);
    hdr.encode(&mut out[0..VmStateHeader::LEN])
        .map_err(|_| Error::Einval)?;
    out.extend_from_slice(&vcpu_blob);
    out.extend_from_slice(&irq_blob);
    Ok(out)
}
```

---

## 3. Symmetric `x86_64` & `aarch64` Hypervisor Dirty Tracking & Lazy Stage-2 Page-In

### 3.1 `x86_64` VMX EPT / SVM NPT Implementation (`x86_64/src/vmm.rs`)

1. **Hardware EPT/NPT Dirty Tracking:**
   * **Intel VMX (`EPT`):** Sets Bit 6 of `EPTP` (`EPT_ENABLE_ACCESSED_DIRTY = 1 << 6`). Hardware atomically sets EPT Leaf Bit 9 (`EPT_DIRTY = 1 << 9`) on guest physical writes (and pushes 512-entry Page Modification Log `PML` buffers when `SECONDARY_EXEC_ENABLE_PML` is supported, falling back transparently to atomic EPT leaf RMW walks `fetch_and(!EPT_DIRTY)` when PML is absent).
   * **AMD SVM (`NPT`):** Uses standard x86-64 nested PTE Bit 6 (`NPT_DIRTY = 1 << 6`) via atomic `fetch_and(!NPT_DIRTY)`.
2. **Synchronous Guest TLB Invalidation (`INVEPT` / `INVLPGA` + `VECTOR_VMM_KICK`):**
   * After clearing EPT/NPT dirty bits, any remote physical CPU actively executing a vCPU of this VM (`active_vcpu_pcpus`) caches guest-physical translations inside its hardware EPT/ASID TLB!
   * The initiator issues `VECTOR_VMM_KICK` IPI to `active_vcpu_pcpus \ {this_cpu}`. That IPI immediately triggers an External-Interrupt VM-exit on the remote physical core; the VM-exit handler executes `invept` (single-context type `1` for `eptp`) or increments SVM `tlb_control` ASID flush, sets its bit in `vmm_kick_ack_mask`, and (if `pause_requested == false`) `VMRESUME`s the vCPU immediately!
3. **vCPU & Timer Continuity (`VmArchSnapshotOps`):**
   * Saves full VMCS/VMCB architectural guest state (`GPRs`, `RIP`, `RFLAGS`, `CR0/2/3/4`, `XCR0`, `XSAVE`/`FXSAVE` FPU/AVX state, segment caches `CS..GS` + `GDTR`/`IDTR`/`LDTR`/`TR`, `EFER`, `STAR`/`LSTAR`/`CSTAR`/`SFMASK`, `KERNEL_GS_BASE`, `SYSENTER_*`, `PAT`, `TSC_AUX`, pending event-injection state) plus virtual LAPIC/IOAPIC registers.
   * Captures `guest_tsc = rdtsc().wrapping_add(vmcs_tsc_offset)` at pause; on `cpu02` resume, writes `new_tsc_offset = saved_guest_tsc.wrapping_sub(rdtsc_on_cpu02())` so Linux `clocksource=tsc` experiences **zero warp** even when `cpu01` and `cpu02` booted hours apart!

### 3.2 `aarch64` EL2 Stage-2 Implementation (`aarch64/src/vmm.rs`)

1. **Universal ARMv8.0-A / ARMv8.1-A Stage-2 Dirty Tracking (`VTTBR_EL2`):**
   * Mirrors Phase M.3's Stage-1 design so `QEMU virt -M virtualization=on` works identically across Cortex-A57/A72 (ARMv8.0) and Neoverse/Apple/ARMv8.1+ (`FEAT_HAFDBS` `VTCR_EL2.HD`):
   * Writable Stage-2 L3 4 KiB descriptors carry `S2_SW_WRITE_CAP` (bit 55), `S2_SW_DIRTY` (bit 56), and Stage-2 Access Permissions `S2AP[7:6]` (`0b01` = Read-Only, `0b11` = Read/Write).
   * `harvest_and_clear_gpa_dirty` atomically transitions dirty/writable L3 Stage-2 descriptors to `S2AP = 0b01` (RO) + `S2_SW_DIRTY = 0`, executes inner-shareable `tlbi ipas2e1is` / `tlbi vmalls12e1is` + `dsb ish`, and kicks active vCPU physical cores via `SGI_VMM_KICK` to synchronize guest execution pipelines.
   * **$O(1)$ Fast EL2 Stage-2 Write-Abort Handler (`ESR_EL2.EC == 0x24`, Data Abort from Lower EL, Permission Fault + `WnR == 1`):**
     Before returning a heavy MMIO exit to `user/r9sl` over `/dev/vm/<id>/wait`, `aarch64/src/vmm.rs` checks `S2_SW_WRITE_CAP`: if set, it atomically CAS-flips `S2AP = 0b11` (RW) | `S2_SW_DIRTY`, executes `tlbi ipas2e1is` + `dsb ish`, and `ERET`s directly back into the Linux guest in `< 150 ns` with **zero host userspace round-trips**!
2. **vCPU, VGICv3 & Virtual Counter Continuity (`CNTVOFF_EL2`):**
   * Saves `X0..X30`, `SP_EL0`, `SP_EL1`, `ELR_EL2`, `SPSR_EL2`, `ELR_EL1`, `SPSR_EL1`, `SCTLR_EL1`, `TCR_EL1`, `TTBR0_EL1`, `TTBR1_EL1`, `MAIR_EL1`, `AMAIR_EL1`, `VBAR_EL1`, `CONTEXTIDR_EL1`, `TPIDR_EL0/EL1/RO_EL0`, `CPACR_EL1`, `ESR_EL1`, `FAR_EL1`, `PAR_EL1`, `CNTV_CTL_EL0`, `CNTV_CVAL_EL0`, 32 $\times$ 128-bit NEON/FP `V0..V31` + `FPCR`/`FPSR`, and virtual GICv3 distributor/redistributor/CPU-interface pending & active bitmaps.
   * Captures `guest_vcnt = cntpct_el0().wrapping_sub(cntvoff_el2)` at pause; on `cpu02` resume, sets `cntvoff_el2 = cntpct_el0_on_cpu02().wrapping_sub(saved_guest_vcnt)` so Linux `arch_sys_counter` is continuous to the sub-microsecond!

### 3.3 Lazy EPT / Stage-2 Demand Fault Decryption on Target (`cpu02`)

Because `user/r9sl`'s 4 GB guest RAM is a `segattach(SG_SHARED)` mapping backed by Phase M.5's **`ds/src/aead_pager.rs`**:
* When `migd` resumes `user/r9sl` and writes `"vcpu resume all"` on `cpu02`, **neither the 4 GB `SG_SHARED` segment nor the EPT/Stage-2 tables need upfront decryption**!
* Whenever a Linux vCPU touches an unmapped `GPA` whose 4 KiB frame sits sealed in `AeadStageTable` (`StagedSlotState::Sealed(ticket)`), the EPT Violation / Stage-2 Translation Fault calls straight into `port/src/pager_bridge.rs` $\to$ `{x86_64,aarch64}/src/aead_fault.rs`, decrypts that single 4 KiB page at ChaCha20 counter `1 + 64 * pkt_page_idx` (cache-hot 64B fault line + non-temporal 4,032B + SIMD/NEON scrub), maps the physical frame into **both** `user/r9sl`'s Stage-1 `SG_SHARED` PTE and `#V`'s EPT/Stage-2 leaf PTE, and resumes the guest vCPU!

---

## 4. Deduplicated Dual-Dirty Pre-Copy Union & Freeze Ordering in `migd`

During pre-copy of `user/r9sl`, a 4 KiB page of guest RAM at `gpa_page = g` is mapped inside `user/r9sl`'s virtual address space at `vpage = sg_shared_base_vpage + g`:
* Guest Linux CPU writes dirty **`/dev/vm/<id>/dirty`** (`gpa_page = g`).
* Host `user/r9sl` VirtIO DMA writes (e.g., incoming `virtio-net` RX packets, `virtio-blk` reads, `virtio-9p` `Rread` buffers) dirty **`/proc/<r9sl_pid>/dirty`** (`vpage = sg_shared_base_vpage + g`).

### 4.1 Zero-Duplicate Bitmap Union (`migd/src/vm_union.rs`)

`migd` translates each dirty `gpa_page` into its corresponding `SG_SHARED` virtual page (`sg_shared_base_vpage + gpa_page`) and computes a single **Roaring Bitmap bitwise OR**:
$$\text{DirtyPages}_{\text{round}} = \text{Dirty}_{\text{proc}} \cup \left(\text{base\_vpage}_{\text{SG\_SHARED}} + \text{Dirty}_{\text{vm\_gpa}}\right)$$
Even if both a Linux vCPU and a `user/r9sl` VirtIO worker mutated the same 4 KiB guest page during Round $k$, `migd` transmits it **at most once** over `MeshLane::BulkPage`!

### 4.2 Strict 4-Layer Quiesce & Rollback Ordering (`VmFreezeRollbackGuard`)

At Phase 3 (Stop-and-Copy), `migd` freezes `user/r9sl`'s subsystems in top-down dependency order so no VirtIO worker or GPU queue receives new guest exits after quiescence:

1. **Freeze Layer 1 (`#V` vCPUs):** Write `"vcpu pause all"` to `/dev/vm/<id>/ctl` $\to$ stops all guest vCPUs and drains in-flight VM-exit completions.
2. **Freeze Layer 2 (`#G` Venus Context):** Write `"freeze"` to `/dev/gpu/<ctx>/ctl` $\to$ drains any in-flight guest `virtio-gpu` / `r9-waybridge` Venus fences.
3. **Freeze Layer 3 (`#p` `user/r9sl` Process Threads):** Write `"trackdirty freeze"` to `/proc/<r9sl_pid>/ctl` $\to$ parks `user/r9sl`'s VirtIO emulation threads at a clean syscall boundary and executes the final Stage-1 SMP TLB shootdown.
4. **Final Delta & Cutover:** Harvest final `(#p dirty | #V dirty)` delta, transfer `/dev/vm/<id>/regs` (`R9VMSNP1`), `/dev/gpu/<ctx>/state.bin` (`R9GPUST1` + `R9VENUS1`), and `/proc/<r9sl_pid>/snap` (`R9PSNAP1`), run `Treclaim(LIVE_SWAP)` on `fossil01` + `term01` (`/dev/wsys`), and resume on `cpu02` in exact reverse order (`#p` stage $\to$ `#G unfreeze` $\to$ `#V regs load` + `"vcpu resume all"` $\to$ `#p thaw`)!
   * *(If any error occurs prior to Step 5 `COMMIT ACK`, `VmFreezeRollbackGuard` unwinds in reverse on `cpu01`: `#p thaw` $\to$ `#G unfreeze` $\to$ `#V vcpu resume all`, so the Linux guest never drops a single packet or frame!)*

```rust
// sys/src/cmd/migd/src/vm_union.rs
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

/// Merges `/proc/<r9sl_pid>/dirty` virtual page indices with `/dev/vm/<id>/dirty`
/// Guest Physical Address page indices (`gpa >> 12`) mapped at `sg_shared_base_vpage`,
/// guaranteeing each 4 KiB page of 4 GB guest RAM streams at most once per round.
pub fn union_proc_and_vm_dirty_pages(
    proc_dirty_vpages: &[u64],
    vm_dirty_gpa_pages: &[u64],
    sg_shared_base_vpage: u64,
    sg_shared_page_count: u64,
) -> Vec<u64> {
    let mut merged = BTreeSet::new();
    for &vp in proc_dirty_vpages {
        merged.insert(vp);
    }
    for &gpa_page in vm_dirty_gpa_pages {
        if gpa_page < sg_shared_page_count {
            if let Some(mapped_vpage) = sg_shared_base_vpage.checked_add(gpa_page) {
                merged.insert(mapped_vpage);
            }
        }
    }
    merged.into_iter().collect()
}
```

---

## 5. `UNSAFE-AUDIT.md` Lockstep Entries

`port/src/vmm.rs`, `port/src/devvm.rs`, `user/r9sl/`, and `sys/src/cmd/migd/` contain **zero `unsafe` blocks** (`#![forbid(unsafe_code)]`). Only the four symmetric hardware hypervisor primitives in `{x86_64,aarch64}/src/vmm.rs` use `unsafe` inline assembly, documented 1:1 in `UNSAFE-AUDIT.md`:

| File & Function | Target Arch | Invariant & Safety Justification |
|---|---|---|
| `x86_64/src/vmm.rs::vmx_invept_single_context` | `x86_64` | Executes Ring-0 `invept` (type 1, 128-bit `eptp` descriptor on aligned stack slot) after atomic EPT dirty-bit clear; checks `CF \| ZF` VMfail flags. |
| `x86_64/src/vmm.rs::vmm_send_host_kick_ipi` | `x86_64` | Dispatches fixed APIC/x2APIC IPI `VECTOR_VMM_KICK` to validated `active_vcpu_pcpus` bitmask to force immediate non-root VM-exit synchronization. |
| `aarch64/src/vmm.rs::el2_tlbi_stage2_ipa_range` | `aarch64` | Executes EL2 `dsb ishst`, `tlbi ipas2e1is` / `tlbi vmalls12e1is`, `dsb ish`, `isb` under active `VTTBR_EL2` VMID after atomic Stage-2 `S2AP` RMW. |
| `aarch64/src/vmm.rs::el2_try_fast_stage2_dirty_abort` | `aarch64` | Atomically CAS-transitions L3 Stage-2 PTE from `(S2AP_RO \| S2_SW_WRITE_CAP)` to `(S2AP_RW \| S2_SW_WRITE_CAP \| S2_SW_DIRTY)` on pinned guest RAM frame and invalidates stale RO IPA translation. |

---

## 6. TDD Implementation Sequence & Exit Gates (`RED` $\to$ Implement $\to$ `2x GREEN`)

### Step-by-Step Landing Order
1. **Step M.7a (`RED` — Portable `#V` Mock-Hypervisor & Union Dirty Tests First):**
   * Add `MockGuestSpace` & `MockVmSnap` unit tests in `port/src/devvm.rs` verifying `DirtyDomain::VmGuestPhys` framing, `VmStateHeader` (`*b"R9VMSNP1"`) 8-byte blob alignment, `Ebusy` rejection when not `Paused`, and `union_proc_and_vm_dirty_pages` deduplication in `sys/src/cmd/migd/src/vm_union.rs`.
   * Confirm `cargo xtask test` fails (`RED`) against stubbed bodies.
2. **Step M.7b (`GREEN` — Portable `port/src/{vmm.rs,devvm.rs}` + Owner Diff Review Pause):**
   * Wire `GuestDirtyTrackingOps`, `VmArchSnapshotOps`, `/dev/vm/<id>/dirty`, extended `/dev/vm/<id>/regs`, and `ctl` (`trackdirty start|stop`, `vcpu pause all`, `vcpu resume all`) into `port/src/vmm.rs` and `port/src/devvm.rs`.
   * **Pause for mandatory owner diff review on `port/src/vmm.rs` and `port/src/devvm.rs`!**
3. **Step M.7c (`GREEN` — Symmetric `x86_64` & `aarch64` Hypervisor Hooks + `UNSAFE-AUDIT.md`):**
   * Land EPT/NPT dirty tracking + `INVEPT` + `TSC_OFFSET` continuity in `x86_64/src/vmm.rs`, Stage-2 dirty tracking + `TLBI IPAS2E1IS` + `CNTVOFF_EL2` continuity in `aarch64/src/vmm.rs` (`Enodev` stub in `riscv64/src/vmm.rs`), and update `UNSAFE-AUDIT.md` in 1:1 lockstep.
4. **Step M.7d (`GREEN` — `migd` `vm=1` Beacon Filter & 4-Layer Freeze Integration + `2x GREEN` QEMU Gate):**
   * Require `vm=1` in target `MeshBeaconV1` attributes whenever a migrating process holds an open `#V` descriptor (`dev_letter == b'V'`), wire `VmFreezeRollbackGuard` + `union_proc_and_vm_dirty_pages` into `migd`, and pass `cargo xtask test-mig --suite vm` twice consecutively (`2x GREEN`) on both `x86_64` and `aarch64`.

### Mandatory Exit Gate Matrix

| Gate ID | Command | Assertions Pinned | Symmetry Requirement |
|---|---|---|---|
| **M7-G1** | `cargo xtask check` | Zero `unsafe` in `port/src/{vmm.rs,devvm.rs}`, `user/r9sl/`, and `sys/src/cmd/migd/`; `UNSAFE-AUDIT.md` matches `{x86_64,aarch64}/src/vmm.rs` 1:1; `clippy -D warnings` clean. | Host + `x86_64` & `aarch64` builds |
| **M7-G2** | `cargo xtask test` | 1. `devvm_dirty_emits_vm_guest_phys_domain_and_requires_ext_obinary`<br>2. `devvm_regs_snapshot_requires_paused_vcpus_and_preserves_guest_clock_ticks`<br>3. `migd_vm_union_deduplicates_overlapping_proc_and_ept_dirty_pages`<br>4. `migd_vm_selector_rejects_targets_missing_vm_beacon_capability`<br>5. `devvm_preserves_chan_untrusted_wire_and_host_rfnolegacy_containment` | Host unit suite (`2x GREEN`) |
| **M7-G3** | `cargo xtask test-mig --suite vm --arch x86-64`<br>`cargo xtask test-mig --suite vm --arch aarch64` | Boots QEMU cluster (`fossil01`, `cpu01`, `cpu02`, `term01`, `-smp 2`, nested virtualization enabled: `-cpu host` / KVM on `x86_64`, `-M virt,virtualization=on` on `aarch64`, driven via Phase M.1 `r9-cc`):<br>1. **Live Linux MicroVM Migration:** `cpu01` boots `user/r9sl` (`-c 2 -m 512`) running an unmodified Linux guest mounting `fossil01`-backed `/mnt/r9` (`v9fs` `9P2000.L`) and running an in-guest memory + file checksum daemon.<br>2. **`migctl move <r9sl_pid> --to <cpu02_hex>`:** Pre-copies unioned `(#p | #V)` dirty pages over `MeshLane::BulkPage`, pauses vCPUs in `< 15 ms`, transfers `R9VMSNP1`, swaps host `9P2000.aead` handles via `Treclaim(LIVE_SWAP)` (`0` `Tlease_revoke`), and resumes on `cpu02` with lazy Stage-2 `#PF` decryption via `aead_fault.rs`!<br>3. **Guest Continuity & Monotonic Clock Pin:** Linux guest `CLOCK_MONOTONIC` shows **0 backward jump and $< 25\text{ ms}$ pause delta**, `/mnt/r9` continues reading/writing without remount or EIO, and rolling guest RAM + file BLAKE3 checksums match bit-for-bit.<br>4. **Wayland Window & `RFNOLEGACY` Containment Pin:** Guest Wayland surface (`r9-waybridge`) remains live inside `term01`'s `rio` desktop (`RemoteAeadDamageStream`), while an `RFNOLEGACY` process on `cpu02` attempting to walk `/n/linux` (`CHAN_UNTRUSTED_WIRE`) is rejected immediately with `Eperm`. | Must pass `2x GREEN` on **both** `x86_64` (`q35`) and `aarch64` (`virt,virtualization=on`) |

---

## 7. Files Touched Summary

* `port/src/vmm.rs` *(Extend with `GuestDirtyTrackingOps` and `VmArchSnapshotOps` — `#![no_std]`, `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `port/src/devvm.rs` *(Add `/dev/vm/<id>/dirty`, `VmStateHeader` snapshot framing on `/dev/vm/<id>/regs`, and `ctl` verbs `trackdirty start|stop`, `vcpu pause all`, `vcpu resume all` — `#![no_std]`, `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `x86_64/src/vmm.rs` *(Implement EPT/NPT dirty harvest, `INVEPT`, `VECTOR_VMM_KICK`, LAPIC/IOAPIC snapshot, and `TSC_OFFSET` continuity)*
* `aarch64/src/vmm.rs` *(Implement Stage-2 `S2AP` dirty harvest + `el2_try_fast_stage2_dirty_abort`, `TLBI IPAS2E1IS`, `SGI_VMM_KICK`, VGICv3 snapshot, and `CNTVOFF_EL2` continuity)*
* `riscv64/src/vmm.rs` *(15-line `Err(Error::Enodev)` trait stub per parity freeze)*
* `UNSAFE-AUDIT.md` *(Add 4 audited VMX/EL2 rows in 1:1 lockstep)*
* `sys/src/cmd/migd/src/{vm_union.rs,source.rs,target.rs,discovery.rs}` *(Add `vm=1` beacon requirement, `union_proc_and_vm_dirty_pages`, and 4-layer `VmFreezeRollbackGuard`)*
* `xtask/src/test_mig.rs` & `flake.nix` *(Add `--suite vm` nested-virtualization multi-node gate + `.#gate-vm-mig-x64` and `.#gate-vm-mig-arm64`)*