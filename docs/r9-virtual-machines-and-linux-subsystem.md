# Plan r9 Virtual Machine Subsystem & Linux Guest Integration Architecture

> **Media-mobility alignment (2026-12-29):** This is architectural background, not current completion evidence. In particular, current `r9-9p` code does not implement Linux `.L` operations or preserve Nix-store symlinks, and the CLI uses `NullForwarder`. The NixOS/r9sl program in `.planning/media-mobility/` introduces a real read-only Linux `.L` backend and software SHM rather than assuming those capabilities. Current `tools/r9-waybridge` is the implementation baseline; do not concurrently recreate the older Smithay/vsock stack.

## 1. Executive Summary & Architectural Overview

The R9 operating system is a memory-safe, pure-Rust reimplementation of Bell Labs' Plan 9 and Harvey operating systems, founded upon the core architectural premise that the network file protocol is the operating system fabric. In modern computing environments, developers and operators require access to Linux toolchains, containerized runtimes, and graphical X11/Wayland applications. In conventional Unix and Windows systems, Linux integration relies either on complex system call emulation layers (such as early WSL1 or lxrun) or monolithic hypervisor managers executing complete secondary desktop environments (such as standard QEMU/KVM virtual machines).

Plan r9 approaches virtualization and Linux guest hosting through its foundational primitives: synthetic device file trees (`Dev` trait), per-process private namespaces (`rfork`), and the 9P distributed file protocol. The **Plan r9 Subsystem for Linux (r9SL)** provides a lightweight, hardware-assisted virtualization container that hosts an unmodified Linux kernel alongside the native r9 userland. Rather than confining the guest to a monolithic, virtualized desktop window or emulating hundreds of volatile POSIX system calls inside the r9 kernel, r9SL couples a kernel-level synthetic hypervisor device (**`#V`** / `/dev/vm`) with a pure-Rust userspace virtual machine monitor (**`user/r9sl`**).

Crucially, graphical Linux applications achieve seamless, per-window integration within r9's native window manager (**`rio`**). A lightweight, Rust-based Wayland bridge inside the Linux guest intercepts individual application top-level surfaces (`xdg_toplevel`) and dynamically provisions corresponding native r9 window surfaces via the `/dev/wsys` and `/dev/draw` interfaces. Backed by r9's VirtIO-GPU (**`#G`**) Venus 3D transport and zero-copy host texture blitting, Wayland guest windows behave as first-class `rio` citizens: they can be swept, resized, occluded, hidden, and layered seamlessly alongside native `acme`, `sam`, and `rc` shells without copying raw framebuffer pixels through guest memory.

### Layered System Architecture

The overall r9SL execution stack spans three synchronized operational layers:

1. **Host Presentation Layer (`rio` & `draw(3)`):**
   * Top-level user interface managing native windows (`rc`, `acme`) alongside isolated Linux application windows (`Firefox`, `VS Code`).
   * Window boundary management, title rendering, and clipping enforced by `/dev/wsys` and `/dev/draw`.
   * Hardware-accelerated compositing executing directly in host GPU VRAM via `#G` host-to-host blits.

2. **Virtual Machine Monitoring & Mediation Layer (`user/r9sl`):**
   * Pure-Rust userspace virtual machine monitor built on `sys/src/libstd_r9/`.
   * Emulates VirtIO-MMIO transport devices: `virtio-net` (bridged to host `/net/ether0`), `virtio-blk` (backed by Fossil or raw storage), `virtio-9p` (serving r9 host files via `9P2000.L`), `virtio-gpu` (forwarding Venus packets to `/dev/gpu/cmd`), `virtio-input` (translating `/dev/mouse` and `/dev/cons`), and `virtio-vsock` (inter-OS control streams).
   * Maps guest physical memory directly into userspace via shared segments (`segattach(SG_SHARED, ...)`).

3. **Kernel Hypervisor Device Layer (`#V` / `/dev/vm`):**
   * Minimal, safe Plan 9 synthetic device exposing the clone-multiplexed interface: `clone`, `ctl`, `mem`, `regs`, `wait`, and `irq`.
   * Abstracts hardware-assisted virtualization (Intel VMX, AMD SVM, ARMv8 EL2, RISC-V H-extension) behind safe kernel traits.
   * Dispatches unhandled MMIO and I/O exits to userspace via the blocking `/dev/vm/<id>/wait` stream.

4. **Linux Guest Virtual Machine:**
   * Unmodified upstream Linux kernel (executing `bzImage` or `Image`) with native VirtIO and DRM/KMS drivers.
   * Minimal guest initramfs containing `r9-waybridge`, a custom Wayland proxy compositor written in Rust using `smithay`.
   * Intercepts `wl_surface` commits from Linux applications and coordinates window allocation with `user/r9sl`.

---

## 2. Comparative Architectural Taxonomy

The architectural mechanics of r9SL differ substantially from historical and contemporary compatibility subsystems, such as Microsoft Windows Subsystem for Linux (WSL1 and WSL2/WSLg), FreeBSD Linuxulator, and Plan 9's historical `linuxemu`:

| Subsystem Dimension | Windows Subsystem for Linux (WSL2 + WSLg) | FreeBSD (Linuxulator) | Plan 9 Legacy (linuxemu) | Plan r9 Subsystem for Linux (r9SL) |
| :--- | :--- | :--- | :--- | :--- |
| **Execution Medium** | Type-1 Hyper-V Utility VM | In-kernel POSIX syscall translation | In-kernel/userland 386 syscall traps | Type-2 Kernel Hypervisor Device (**`#V`**) + Userspace VMM |
| **System Call Handling** | Real Linux kernel running in VM | 500+ Linux syscalls emulated in FreeBSD kernel | Trap emulation of Linux 2.2/2.4 syscalls | Zero POSIX syscalls in r9; guest executes unmodified Linux kernel |
| **Host-to-Guest Storage** | Windows 9P server over Hyper-V Vsock to Linux v9fs | Direct translation to native ZFS/UFS vnodes | Direct mapping to Plan 9 channel files | Native **`legacy_9p.rs`** (9P2000.L) over VirtIO-9P / VMM memory |
| **Guest-to-Host Storage** | `\\wsl$\` Windows network redirector | Native filesystem paths | Native Plan 9 filesystem paths | Linux 9P server mounted directly into r9 namespace at **`/n/linux`** |
| **Graphical Display Architecture** | RDP (Remote Desktop Protocol) rail stream to Windows DWM | Shared X11 socket / native FreeBSD DRM | Software 2D frame buffer copies | Per-surface **Wayland-to-`/dev/wsys`** bridge with **`#G`** Venus 3D |
| **Window Compositing** | Weston / XWayland inside VM composited via RDP | X11 / Wayland server on host | 2D software blit into single `rio` window | Native **`rio`** per-window clipping with host VRAM texture blitting |
| **Host System Invariants** | Complex win32k.sys and NT kernel interfaces | Monolithic POSIX kernel modifications | Fragmented static syscall tables | Strictly closed syscall table; no `ioctl`, no `mmap`; safe Rust in `port/` |

---

## 3. The Kernel Virtual Machine Device: `#V` (`/dev/vm`)

To uphold r9's architectural invariants—a strictly closed system call table, no binary `ioctl` entry points, and an absolute `#![forbid(unsafe_code)]` boundary in the portable `port/` crate—hardware virtualization is decoupled into a minimal, architecture-specific trap handler and a connection-multiplexed Plan 9 synthetic device.

### 3.1 Architecture-Specific Hardware Traits

Hardware-assisted virtualization requires executing low-level CPU instructions (Intel VMX, AMD SVM, ARMv8 EL2 hypervisor extensions, or RISC-V H-extension). These operations are encapsulated within the architecture crates (`x86_64/`, `aarch64/`, `riscv64/`) behind audited `// SAFETY:` blocks, exposing a uniform, safe Rust trait to `port/`:

```rust
// port/src/vmm.rs - Safe Hardware Virtualization Trait
pub trait HypervisorTarget: Send + Sync {
    /// Initializes hardware virtualization structures on the current CPU
    fn init_hardware(&self) -> Result<(), KernelError>;
    
    /// Creates a hardware-assisted guest address space (EPT/NPT/Stage-2)
    fn create_guest_address_space(&self) -> Result<Box<dyn GuestAddressSpace>, KernelError>;
    
    /// Allocates an architecture-specific vCPU execution context
    fn create_vcpu(&self, id: u32, space: &dyn GuestAddressSpace) -> Result<Box<dyn VirtualCpu>, KernelError>;
}

pub trait VirtualCpu: Send {
    /// Enters guest execution (VMLAUNCH/VMRESUME, ERET) until a VM-exit occurs
    fn run(&mut self) -> Result<VmExitReason, KernelError>;
    
    /// Reads the current register state
    fn get_regs(&self) -> VcpuRegisters;
    
    /// Mutates the register state (instruction pointer, general registers)
    fn set_regs(&mut self, regs: &VcpuRegisters) -> Result<(), KernelError>;
    
    /// Injects an interrupt or exception vector into the guest context
    fn inject_irq(&mut self, vector: u8);
}
```

On `x86_64/src/vmm.rs`, the driver manages the Virtual Machine Control Structure (VMCS) on Intel processors or the Virtual Machine Control Block (VMCB) on AMD processors, configuring Extended Page Tables (EPT) or Nested Page Tables (NPT) for physical memory translation.

### 3.2 Namespace Representation: The `/dev/vm` Tree

The kernel device `#V` implements the Plan 9 `Dev` trait and mounts at `/dev/vm/`. Following the clone-multiplexed convention shared by `/net/tcp` and `/dev/gpu` (`#G`), opening `/dev/vm/clone` allocates an isolated virtual machine container:

* `/dev/vm/clone`: Reading or opening allocates a new VM context.
* `/dev/vm/<id>/ctl`: Plain-text ASCII control commands.
* `/dev/vm/<id>/mem`: Guest physical address space backing file.
* `/dev/vm/<id>/regs`: Binary or structured vCPU register state.
* `/dev/vm/<id>/wait`: Blocking read stream for VM-exit events.
* `/dev/vm/<id>/irq`: Interrupt signaling line.

#### File Node Mechanics and Protocol:
* **`/dev/vm/clone` (Mode `0o666`):** Opening this file allocates an unused VM context ID $N$, initializes the hardware EPT/Stage-2 page root, and redirects the open channel (`Chan`) directly to `/dev/vm/<id>/ctl`.
* **`/dev/vm/<id>/ctl` (Mode `0o660`):** Accepts line-oriented plain-text control commands:
  * `vcpu create <id>`: Allocates a new virtual processor within the container.
  * `vcpu run <id>`: Signals the kernel to schedule the designated vCPU.
  * `memmap <gpa> <size> <flags>`: Binds a span of guest physical addresses (GPA) to host physical memory frames.
  * `irqline <vector> <level>`: Asserts or de-asserts a virtual interrupt line (feeding the virtual PIC/APIC or GIC).
* **`/dev/vm/<id>/mem` (Mode `0o660`):** Represents the contiguous guest physical memory address space. The userspace VMM attaches this memory into its own address space using Plan 9's native segment attachment system call:
  ```rc
  segattach(SG_SHARED, fd, va, size)
  ```
  This creates a lazily shared segment (`segshare`), giving the VMM direct pointer access to guest memory for loading the kernel, initramfs, and executing zero-copy VirtIO ring transfers.
* **`/dev/vm/<id>/wait` (Mode `0o440`):** A blocking event stream. When a vCPU exits to host mode due to an unhandled I/O instruction (`IN`/`OUT`), MMIO access (access to unmapped physical memory ranges), or hypercall, reading `/dev/vm/<id>/wait` returns a 64-byte structured `VmExitEvent` record.
* **`/dev/vm/<id>/regs` (Mode `0o660`):** Exposes the vCPU register state. In standard operations, this file supports `EXT_OBINARY` zero-copy binary struct reads and writes, avoiding string parsing on high-frequency context inspection paths.

---

## 4. The Userspace Virtual Machine Monitor (`user/r9sl`)

The userspace VMM is a native Plan 9 binary written in pure Rust (targeting the native **`sys/src/libstd_r9/`** platform library). It acts as the orchestration and device emulation engine, running entirely in user space with zero hypervisor complexity polluting the kernel core.

### 4.1 Internal Architecture of `r9sl`

The VMM organizes its workload across three primary concurrent modules:

1. **vCPU Runner Threads:**  
   Dedicated worker threads per virtual CPU that continuously write `vcpu run <id>` to `/dev/vm/<id>/ctl` and block reading `/dev/vm/<id>/wait`. When a VM-exit event is received, the runner decodes the exit payload (e.g., MMIO read or write), routes it to the registered VirtIO device handler, and resumes execution.
2. **VirtIO Device Emulation Engine:**  
   Implements pure-Rust, memory-mapped VirtIO device models:
   * `virtio-net`: Bridges guest network packets to host `/net/ether0` or an internal virtual bridge.
   * `virtio-blk`: Maps guest block I/O to a backing Fossil file or raw NVMe disk slice.
   * `virtio-9p`: Serves the r9 host namespace to the guest via `port/src/legacy_9p.rs` (9P2000.L).
   * `virtio-gpu`: Intercepts guest Venus 3D commands and forwards them directly to the host `#G` device (`/dev/gpu/cmd`).
   * `virtio-input`: Translates native `/dev/mouse` and `/dev/cons` inputs into Linux evdev events.
   * `virtio-vsock`: Establishes high-speed socket streaming between guest Wayland proxies and the host window manager.
3. **Guest Physical Memory Map:**  
   Attached via `segattach(SG_SHARED, mem_fd, 0x100000000, 4GB)`:
   * `0x00000000` to `0x0009FFFF`: Real Mode Lower Memory & BIOS data structures.
   * `0x00100000` to `0x07FFFFFF`: Linux Kernel text/data, `bzImage`, and protected-mode `boot_params`.
   * `0x08000000` to `0x0FFFFFFF`: Compressed Initramfs payload.
   * `0xE0000000` to `0xEFFFFFFF`: Memory-Mapped I/O (MMIO) apertures for VirtIO control rings.

### 4.2 Linux Bootstrapping Sequence
1. **Memory Allocation:** `r9sl` opens `/dev/vm/clone`, receiving context ID `0`. It writes `memmap 0 0x100000000 7` (allocating 4GB of RAM) to `/dev/vm/0/ctl`. It invokes `segattach(SG_SHARED, mem_fd, 0, 4GB)` to map the guest RAM into its own virtual space.
2. **Payload Loading:** The VMM reads the Linux kernel image (`/boot/bzImage`) and initramfs directly from Fossil. It parses the 16-bit real-mode kernel setup header, verifies the `0x53726448` (`HdrS`) magic signature, and writes the 32-bit protected-mode boot parameters (`struct boot_params` / "zero page") at guest address `0x00090000`.
3. **Command-Line Configuration:** The VMM injects the kernel command line into guest RAM:
   ```text
   console=hvc0 root=/dev/ram0 rw init=/init pci=off virtio_mmio.device=1M@0x1e000000:32 ...
   ```
4. **vCPU Initialization:** The VMM writes `vcpu create 0` to `ctl`. It sets initial register states in `/dev/vm/0/regs`:
   * `%rip`: `0x00100000` (Kernel 64-bit entry point)
   * `%rsi`: `0x00090000` (Pointer to `boot_params`)
   * `%rsp`: `0x0008F000` (Initial stack)
   * `%cr0`, `%cr3`, `%cr4`: Standard 64-bit long-mode paging control registers pointing to a minimal pre-built identity page table.
5. **Execution Loop:** The VMM launches a worker thread that writes `vcpu run 0` to `ctl` and loops reading `/dev/vm/0/wait`. When MMIO exits occur (e.g., accesses to VirtIO registers), the VMM processes the request in user space and restarts execution.

---

## 5. Bidirectional 9P Filesystem Fabric

Filesystem interoperability between Plan r9 and the Linux guest operates symmetrically through the 9P protocol. Rather than requiring opaque virtual disk images for all shared data, both operating systems expose their directory trees natively to each other.

### 5.1 Storage Integration Topology

Storage integration operates in both directions across virtual machine boundaries:

1. **Host-to-Guest Storage (`r9 -> Linux`):**
   * The r9 host namespace (such as `/usr/glenda` or the root `/`) is bound by `r9sl` to an emulated `virtio-9p` device.
   * File transactions are processed via `port/src/legacy_9p.rs`, negotiating the `9P2000.L` dialect (Linux VFS extensions).
   * Inside the Linux guest, the Linux `v9fs` driver mounts the tree directly:
     ```bash
     mount -t 9p -o trans=virtio,version=9p2000.L,cache=mmap,msize=512000 r9host /mnt/r9
     ```
   * Linux applications read and write files on r9's Fossil file system at memory-mapped line rates.

2. **Guest-to-Host Storage (`Linux -> r9`):**
   * The Linux guest executes a lightweight 9P server daemon (`diod` or standalone Rust server) listening over `virtio-vsock`.
   * On the r9 host, the socket channel is posted to `/srv` and mounted into the user's private namespace:
     ```rc
     mount -c /srv/r9sl_vsock /n/linux
     ```
   * Native Plan 9 utilities (`sam`, `acme`, `rc`) can inspect, edit, and compile code inside the Linux root filesystem:
     ```rc
     sam /n/linux/etc/nginx/nginx.conf
     cp /n/linux/home/user/model.bin /usr/glenda/data/
     ```

### 5.2 Security Isolation & `rfork(RFNOLEGACY)`

Because standard Linux `9P2000.L` operates over unencrypted shared memory channels, it is treated by r9 as a legacy protocol:
* The resulting mount channel is tagged internally as `CHAN_UNTRUSTED_WIRE`.
* High-security processes executed with the **`RFNOLEGACY`** flag (`rfork(RFNOLEGACY)`) are strictly forbidden by the r9 kernel from binding, mounting, or traversing channels linked to the Linux guest, preventing cross-tenant information leakage.

---

## 6. Graphical Integration: Per-Window `rio` Mapping with Wayland

Traditional virtual machine environments display guest graphics as a single monolithic desktop window: Linux boots a complete X11 or Wayland desktop (such as GNOME or Sway), and the user sees a single large `rio` window containing the entire foreign desktop.

Plan r9 implements **Seamless Per-Window Mapping (WSLg-Style)**. Individual Linux graphical applications (e.g., Firefox, VS Code, Blender) appear as independent, native windows in `rio`.

### 6.1 The Graphical Pipeline Flow

The per-window graphical pipeline coordinates four discrete stages between guest and host:

1. **Surface Creation in Guest:**  
   When a Linux application (such as Firefox) launches, it connects to the guest Wayland socket (`wayland-0`). It creates an `xdg_toplevel` surface with a requested width, height, and title.
2. **Buffer Allocation via VirtIO-GPU:**  
   The application allocates render buffers through the Linux DRM/KMS subsystem (`/dev/dri/renderD128`), which is backed by r9's VirtIO-GPU driver. Render buffers are allocated as host-side Venus blob resources (`RESOURCE_CREATE_BLOB`), returning a 32-bit Host Resource ID (`gpu_res_id`).
3. **Commit Notification & Window Binding:**  
   When the client finishes rendering a frame, it issues `wl_surface.commit`. The guest bridge (`r9-waybridge`) captures the `gpu_res_id` and damage rectangle, and notifies the host VMM across `virtio-vsock`. The VMM creates a native `rio` window via `/dev/wsys/new`, and binds the host texture to the window's `draw(3)` image using the `b` command:
   ```text
   b <image_id> RGBA32 0 0 0 <width> <height> <gpu_res_id>
   ```
4. **Zero-Copy Host VRAM Compositing:**  
   When `rio` executes its desktop compositing pass, the kernel detects that both source and destination images possess host GPU resource IDs. Instead of reading pixels back into guest RAM, the kernel emits an immediate `emit_host_gpu_blit()` command over the VirtIO queue. The frame blits directly within host VRAM in less than 0.2 milliseconds, achieving native 60–120 FPS performance.

### 6.2 Input and Clipboard Synchronization
* **Mouse Navigation:** The VMM launches a worker thread reading the window's `/dev/wsys/<win_id>/mouse`. Plan 9 mouse packets (`[m, x, y, buttons, msec]`) are translated into Wayland `wl_pointer` events (motion, button press, axis scroll) and dispatched across `virtio-vsock` directly to the focused Linux application.
* **Keyboard Focus:** Keystrokes received from `/dev/wsys/<win_id>/cons` are translated into standard Linux evdev keycodes and transmitted via `wl_keyboard`.
* **Clipboard Snarfing:** r9's universal clipboard device (`/dev/snarf`) is monitored by the VMM. When text is highlighted or copied inside r9, the VMM asserts ownership of the Wayland data source (`wl_data_device`). Conversely, when a Linux app copies data to the Wayland selection, the VMM streams the text directly into `/dev/snarf`.

---

## 7. Operational Workflow & Command-Line Usage

Running virtual machines and launching integrated Linux applications is managed through concise Plan 9 shell scripts:

### 7.1 Booting the Headless Linux Subsystem
To launch the background Linux VM with 4 vCPUs, 4GB of RAM, and shared storage:

```rc
#!/bin/rc
# /rc/bin/r9sl-boot

# 1. Start r9sl VMM in background
r9sl -c 4 -m 4096 \
     -k /boot/bzImage \
     -i /boot/initramfs.cpio.gz \
     -s r9host=/usr/glenda \
     -v &

# 2. Mount Linux guest files into local namespace once booted
sleep 3
mount -c /srv/r9sl_vsock /n/linux

echo 'r9SL Linux Subsystem operational. Mounted at /n/linux'
```

### 7.2 Launching Integrated Linux GUI Applications
To launch a Linux application in an integrated `rio` window:

```rc
#!/bin/rc
# /rc/bin/lxapp

if (~ $#* 0) {
    echo 'usage: lxapp <command> [args...]' >[1=2]
    exit usage
}

# Issue execution request over vsock to guest waybridge
echo exec $* > /n/linux/dev/waybridge_ctl
```

When `lxapp firefox` is invoked:
1. `r9-waybridge` spawns Firefox inside the Linux VM.
2. Firefox requests an `xdg_toplevel` Wayland surface.
3. `r9sl` creates a new window in `rio` with the title `"Firefox (Linux)"`.
4. The user sweeps the window rectangle across the `rio` desktop using mouse button 3.
5. Firefox renders hardware-accelerated 3D graphics directly into the window surface.

---

## 8. Multi-Phase Implementation Roadmap

The virtual machine and Linux subsystem is scheduled across four engineering phases:

1. **Phase VM.1 — Kernel `#V` & Headless VM Bring-Up:**
   * Architecture crates (`x86_64/src/vmm.rs`): Implement hardware VMX/SVM detection, EPT/NPT setup, and vCPU context switching.
   * Portable kernel (`port/src/devvm.rs`): Implement the `#V` synthetic file device (`clone`, `ctl`, `mem`, `regs`, `wait`).
   * Userspace monitor (`user/r9sl/`): Build minimal `bzImage` loader, serial console wiring, and basic execution loop.

2. **Phase VM.2 — Bidirectional 9P Storage Fabric:**
   * Kernel translation gateway (`port/src/legacy_9p.rs`): Implement `9P2000.L` VFS operations.
   * VMM integration: Emulate `virtio-9p` MMIO device allowing the Linux guest to mount the host at `/mnt/r9`.
   * Guest integration: Post guest 9P server over `virtio-vsock` to mount the Linux rootfs at `/n/linux`.

3. **Phase VM.3 — Desktop-in-a-Window Graphics & Input:**
   * Emulate `virtio-gpu` 2D scanout and frame buffer routing to a single `rio` window.
   * Map `/dev/mouse` and `/dev/cons` to `virtio-input`.
   * Synchronize `/dev/snarf` with the guest clipboard.

4. **Phase VM.4 — Seamless Per-Window Wayland Mapping:**
   * Guest compositor (`r9-waybridge`): Implement lightweight `smithay`-based Wayland proxy.
   * Host VMM: Handle dynamic window allocation via `/dev/wsys`.
   * Hardware acceleration: Bind Venus 3D resources to `draw(3)` images via the `b` command for zero-copy host VRAM blitting.

### Roadmap Verification Gate Matrix

| Phase Identifier | Core Deliverable Scope | Pre-requisite Subsystems | Verification Exit Gate |
| :--- | :--- | :--- | :--- |
| **Phase VM.1** | **Kernel `#V` & Headless Boot:** Hardware virtualization traits in `x86_64/`, `/dev/vm` synthetic device in `port/`, minimal `r9sl` VMM booting Linux kernel to serial shell. | Milestone S (Multi-CPU SMP), `libstd_r9` | Linux boots to busybox prompt inside an `rc` terminal window. |
| **Phase VM.2** | **Bidirectional 9P Storage:** `9P2000.L` VFS protocol stubs, `virtio-9p` transport, Linux guest mounts host at `/mnt/r9`, r9 mounts guest at `/n/linux`. | Phase VM.1, Phase 4 (Distributed 9P) | Reading and writing files between r9 Fossil and Linux guest verified without corruption. |
| **Phase VM.3** | **Windowed 2D Display & Input:** Monolithic 2D Linux desktop rendered in single `rio` window, `/dev/mouse`, `/dev/cons`, and `/dev/snarf` synchronized. | Phase VM.2, Phase 7 (`devdraw`/`#i`) | Wayland desktop session renders at 60 FPS inside a single `rio` window with responsive input. |
| **Phase VM.4** | **Seamless Per-Window Wayland Mapping:** `r9-waybridge` compositor in guest, dynamic `/dev/wsys` window creation, Venus 3D host texture blitting via `draw(3)`. | Phase VM.3, Phase 7 (`#G` Venus) | Multiple Linux GUI applications (e.g. Firefox, xclock) run in independent, overlapping `rio` windows with hardware 3D blits. |

---

## 9. Testing & Verification Matrix

Automated verification of the virtual machine subsystem is integrated directly into r9's **`xtask`** and **`minimega`** test suites:

| Test Harness Suite | Target Architecture / Environment | Test Execution Procedure | Success Invariant Criteria |
| :--- | :--- | :--- | :--- |
| **`xtask boot-test-vm`** | QEMU `q35` with nested KVM (`-cpu host`) | Boots r9 kernel, runs `r9sl` with minimal test Linux kernel and initramfs executing `init=/bin/sh`. | VM-exits handle correctly; Linux shell outputs `"r9sl boot pass"` to serial stream. |
| **`xtask test-vm-9p`** | QEMU `q35` with VirtIO-9P | Linux guest creates files and directories inside `/mnt/r9`; r9 host verifies file presence and mode bits. | POSIX file modes, directory entries, and large I/O reads/writes match bit-for-bit. |
| **`xtask test-vm-security`** | QEMU `q35` with `rfork(RFNOLEGACY)` | Process forks with `RFNOLEGACY` and attempts to open `/n/linux` or walk guest channels. | All open and walk operations fail immediately with `Eperm`. |
| **`minimega cluster-vm`** | Multi-node `minimega` testbed | Spawns compute nodes running `r9sl` instances with remote X11/Wayland applications. | Dynamic window creation under `/dev/wsys` succeeds; latency remains below 16ms per frame. |
