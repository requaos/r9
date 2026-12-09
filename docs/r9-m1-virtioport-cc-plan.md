# Phase M.1: VirtIO Multiport Console (`devvirtioport.rs`) & Pure-Rust `r9-cc` Cluster Guest Responder

* **Series:** ADR-008 (Rev 2) Live Migration & Mesh Cluster Verification — Phase M.1 of M.8
* **Date:** 2026-12-08
* **Status:** Ready for Implementation (`RED` $\to$ Implement $\to$ `2x GREEN` on `x86_64` & `aarch64`)
* **Depends On:** `port/src/virtio.rs` (`CommonCfg` / `RingMem` safe DMA arena), `sys/src/libstd_r9/` (`std` + native ELF64 toolchain), `xtask` QEMU runner
* **Unlocks:** Phases M.2–M.8 automated 2-node QEMU socket harness (`cargo xtask test-mig`) and 12-node Sandia `minimega` Mesh testbed (`cluster_topology.mm`) without porting Go or `miniccc` to r9 userland
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, native static ELF64 via `rust-lld`, `#![forbid(unsafe_code)]` in `port/` & `sys/src/cmd/r9-cc/`, symmetric `x86_64` + `aarch64` PCI/MMIO transport parity, `UNSAFE-AUDIT.md` lockstep, **owner diff review required on `port/src/devvirtioport.rs`**)

---

## 1. Architectural Scope & Problem Statement

Both the **12-node Mesh Permissions Testbed** (`da01`, `fossil01`, `venti01..03`, `cpu01..06`, `term01..02`) and the **ADR-008 Live Migration Harness** orchestrate multi-VM cluster actions out-of-band so test control traffic never perturbs in-band `/net/mesh` `9P2000.aead` timings, packet captures (`pcap`), or `revoked.roar` fault-injection tests.

Sandia `minimega` injects out-of-band guest commands, staged test scripts, and file artifacts through a VirtIO Console Multiport device (`virtio-serial-pci` on `x86_64` `q35`, `virtio-serial-device` / `virtio-serial-pci` on `aarch64` `virt`) carrying a named port (`org.sandia.minimega.cc` or `cc`). Historically, guests ran `miniccc` (a monolithic Go agent). Porting Go's runtime to Plan r9 violates binary minimalism and duplicates `sys/src/libstd_r9/`; the pure-Rust responder is linked as native static ELF64 instead.

Phase M.1 delivers a zero-`unsafe`, two-part pure-Rust stack:

1. **Kernel Synthetic Device (`port/src/devvirtioport.rs`, `#P` / `/dev/virtio-ports/`):**
   * Implements VirtIO 1.2 Console Device ID `3` with `VIRTIO_CONSOLE_F_MULTIPORT` (`1 << 1`) strictly under `#![forbid(unsafe_code)]` on top of `port/src/virtio.rs` (`CommonCfg`, `Virtqueue`, and `RingMem` index-arena descriptors).
   * Dynamically populates `/dev/virtio-ports/<sanitized_name>` as the host announces `VIRTIO_CONSOLE_PORT_NAME` control messages on control virtqueues `2` (`c_rxq`) and `3` (`c_txq`), plus an alias `/dev/virtio-ports/cc` when `org.sandia.minimega.cc` is bound.
   * Works identically over VirtIO PCI Modern (`x86_64` `q35` and `aarch64` `virt` PCIe) and VirtIO MMIO (`aarch64` `virt` microVM).
2. **Userspace Guest Responder (`sys/src/cmd/r9-cc/`, compiled via `cargo xtask std --program r9-cc`):**
   * Pure-Rust `libstd_r9` daemon (`#![forbid(unsafe_code)]`) opening `/dev/virtio-ports/cc`.
   * Multiplexes **both** binary length-prefixed `MMCC` TLV frames (for `minimega` host control bridges) **and** single-line NDJSON control frames (detected via leading `'{'` byte `0x7B`) so `cargo xtask test-cc` and `cargo xtask test-mig` can drive multi-VM QEMU topologies directly over host UNIX domain sockets with zero external host daemons!
   * Enforces strict `sanitize_under_root` path-traversal rejection, spills commands $> 96$ bytes to `/tmp/miniccc/cmd_<id>.rc` (respecting `r9`'s 128-byte per-argument `exec` ceiling), supports backgrounded daemons (`migd &`, `beacon &`) without hanging `stdout`/`stderr` pipes, and preserves Plan 9 namespace mounts when requested.

```text
================================================================================================
                   PHASE M.1 OUT-OF-BAND CLUSTER CONTROL DATAFLOW
================================================================================================

  [Host: minimega OR cargo xtask test-*]
    │  UNIX Socket (-chardev socket,id=cc0,path=... -device virtserialport,name=cc,...)
    ▼
  [QEMU VirtIO Serial Device (ID 3, VIRTIO_CONSOLE_F_MULTIPORT)]
    │  vq0/1: Port 0 RX/TX  │  vq2/3: Control RX/TX  │  vq4/5: Port 1 ("cc") RX/TX
    ▼
  [Kernel: port/src/devvirtioport.rs (#![forbid(unsafe_code)])]
    ├── Control RX drains VIRTIO_CONSOLE_DEVICE_READY / PORT_ADD / PORT_NAME / PORT_OPEN
    ├── Projects synthetic directory:
    │     /dev/virtio-ports/ctl
    │     /dev/virtio-ports/cc        (alias if host names port "org.sandia.minimega.cc")
    │     /dev/virtio-ports/<port_N>
    └── Ring-buffered blocking Read + chunked DMA Write + host-open EOF/flow-control
    ▼
  [Userspace: /bin/r9-cc (libstd_r9 -> rust-lld -> native static ELF64)]
    ├── Auto-detects wire framing per message:
    │     • 0x4D 'M' ("MMCC"): Binary 20-byte header + TLV payload
    │     • 0x7B '{' (NDJSON): Line-delimited JSON for direct xtask socket gates
    ├── Stages files safely under /tmp/miniccc/files/ (rejects "..", absolute roots)
    ├── Spills scripts > 96B to /tmp/miniccc/cmd_<id>.rc -> /bin/rc
    └── Returns structured exit_code, stdout, stderr, or background PID
```

---

## 2. VirtIO Multiport Console Specification (`port/src/devvirtioport.rs`)

### 2.1 VirtIO Device ID 3 Feature Bits, Queue Layout & Control Header

Per VirtIO 1.2 §5.3 (Console Device), when `VIRTIO_CONSOLE_F_MULTIPORT` (`bit 1`) is negotiated alongside `VIRTIO_F_VERSION_1` (`bit 32`):

* **Device Configuration Layout (`virtio_console_config`, 12 bytes LE):**
  * `cols: u16` (offset `0`)
  * `rows: u16` (offset `2`)
  * `max_nr_ports: u32` (offset `4`, capped at `MAX_VIRTIO_PORTS = 8` in `r9` for static, slab-friendly bounded memory)
  * `emerg_wr: u32` (offset `8`)
* **Virtqueue Indexing Rule (VirtIO 1.2 §5.3.2):**
  * `vq 0`: `receiveq(port 0)`
  * `vq 1`: `transmitq(port 0)`
  * `vq 2`: `control receiveq` (host $\to$ guest control events)
  * `vq 3`: `control transmitq` (guest $\to$ host control acks)
  * For `port_id >= 1`:
    $$\text{rxq}(\text{port\_id}) = 2 \times (\text{port\_id} + 1), \qquad \text{txq}(\text{port\_id}) = 2 \times (\text{port\_id} + 1) + 1$$
* **8-Byte Control Message Header (`virtio_console_control`, LE):**
  ```text
  offset 0..4: id    (u32 LE) — Port number (0..max_nr_ports)
  offset 4..6: event (u16 LE) — Control event code (0..=7)
  offset 6..8: value (u16 LE) — Event-dependent boolean or status value
  offset 8..N: payload        — UTF-8 port name on VIRTIO_CONSOLE_PORT_NAME (event = 7)
  ```

| Event Constant | Code | Direction | Kernel Action in `devvirtioport.rs` |
|---|---|---|---|
| `VIRTIO_CONSOLE_DEVICE_READY` | `0` | Guest $\to$ Host | Sent with `value = 1` immediately after pre-populating `c_rxq` (`vq 2`) buffers and asserting `DRIVER_OK`. |
| `VIRTIO_CONSOLE_DEVICE_ADD` | `1` | Host $\to$ Guest | Allocates `PortSlot[id]`, pre-populates `rxq(id)` with 4 KB `RingMem` slices, replies `PORT_READY (value = 1)` on `c_txq` (`vq 3`). |
| `VIRTIO_CONSOLE_DEVICE_REMOVE` | `2` | Host $\to$ Guest | Marks `PortSlot[id]` removed, wakes blocked readers/writers with EOF (`0` bytes / `Ehungup`), unpublishes directory entry. |
| `VIRTIO_CONSOLE_PORT_READY` | `3` | Guest $\to$ Host | Sent on `c_txq` in response to `DEVICE_ADD`. |
| `VIRTIO_CONSOLE_CONSOLE_PORT` | `4` | Host $\to$ Guest | Tags port as console-capable (`is_console = true`); replies `PORT_OPEN(1)` if already opened. |
| `VIRTIO_CONSOLE_RESIZE` | `5` | Host $\to$ Guest | Updates `cols`/`rows` metadata exposed in `/dev/virtio-ports/ctl`. |
| `VIRTIO_CONSOLE_PORT_OPEN` | `6` | Bidirectional | Host $\to$ Guest sets `host_open = (value != 0)` and wakes writers/readers; Guest $\to$ Host emitted when `devopen`/`devclose` transitions `open_refcount` $0 \leftrightarrow 1$. |
| `VIRTIO_CONSOLE_PORT_NAME` | `7` | Host $\to$ Guest | Strips trailing NULs, sanitizes `[A-Za-z0-9._-]` into `PortSlot.name` (max 48B); if name equals `"org.sandia.minimega.cc"`, also sets `alias_cc = true` so `/dev/virtio-ports/cc` resolves directly to this port! |

---

### 2.2 Synthetic Namespace & `Qid` Mapping (`/dev/virtio-ports/`)

Bound into `/dev` during boot (`bind -a '#P' /dev` or via root `devtab` registration alongside `#c`, `#G`, `#V`):

| Path | `Qid.path` | Mode | Semantics |
|---|---|---|---|
| `/dev/virtio-ports` | `QID_DIR` (`0x0001`) | `0o555 \| DMDIR` | Synthetic directory listing `ctl` and all active named ports (+ `cc` alias if active). |
| `/dev/virtio-ports/ctl` | `QID_CTL` (`0x0002`) | `0o444` | ASCII status dump: `port <id> name=<name> guest_open=<0\|1> host_open=<0\|1> rx_queued=<bytes>\n`. |
| `/dev/virtio-ports/<name>` | `QID_PORT_BASE + id` | `0o660` | Bidirectional byte stream for port `id`. First `open` sends `PORT_OPEN(1)` to host; final `close` sends `PORT_OPEN(0)`. |
| `/dev/virtio-ports/cc` | `QID_CC_ALIAS \| id` | `0o660` | Appears automatically if a port is named `cc` directly (single entry) or as a convenience alias if the host configured `name=org.sandia.minimega.cc`. |

---

### 2.3 Safe Kernel Implementation (`port/src/devvirtioport.rs`)

> **Standing Rule Reminder:** Because `port/src/devvirtioport.rs` resides in `port/src/`, this file enforces `#![forbid(unsafe_code)]` and **requires explicit owner diff review** before landing. All DMA memory accesses go through `port/src/virtio.rs`'s safe `RingMemSlice` API (`read_bytes` / `write_bytes`).

```rust
// port/src/devvirtioport.rs
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::min;

use crate::chan::{Chan, ChanMode};
use crate::dev::{Dev, DirEntry, OpenMode, Qid, QidType};
use crate::error::{Error, Result};
use crate::sync::{IrqSpinLock, Rendezvous};
use crate::virtio::{VirtioTransport, Virtqueue, RingBufHandle, VIRTIO_F_VERSION_1};

pub const VIRTIO_ID_CONSOLE: u16 = 3;
pub const VIRTIO_CONSOLE_F_SIZE: u64 = 1 << 0;
pub const VIRTIO_CONSOLE_F_MULTIPORT: u64 = 1 << 1;

pub const MAX_VIRTIO_PORTS: usize = 8;
pub const PORT_RX_RING_CAP: usize = 64 * 1024; // 64 KiB per-port kernel RX ring
pub const DMA_CHUNK_BYTES: usize = 4096;
pub const MAX_PORT_NAME_LEN: usize = 48;

// VirtIO 1.2 §5.3.6 Control Events
pub const VIRTIO_CONSOLE_DEVICE_READY: u16 = 0;
pub const VIRTIO_CONSOLE_DEVICE_ADD: u16 = 1;
pub const VIRTIO_CONSOLE_DEVICE_REMOVE: u16 = 2;
pub const VIRTIO_CONSOLE_PORT_READY: u16 = 3;
pub const VIRTIO_CONSOLE_CONSOLE_PORT: u16 = 4;
pub const VIRTIO_CONSOLE_RESIZE: u16 = 5;
pub const VIRTIO_CONSOLE_PORT_OPEN: u16 = 6;
pub const VIRTIO_CONSOLE_PORT_NAME: u16 = 7;

const QID_ROOT: u64 = 0;
const QID_PORTS_DIR: u64 = 1;
const QID_PORTS_CTL: u64 = 2;
const QID_PORT_BASE: u64 = 0x100;
const QID_CC_ALIAS_BIT: u64 = 0x8000;

/// Safe 8-byte little-endian codec for `virtio_console_control`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleControlHdr {
    pub id: u32,
    pub event: u16,
    pub value: u16,
}

impl ConsoleControlHdr {
    pub const LEN: usize = 8;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0..4].copy_from_slice(&self.id.to_le_bytes());
        out[4..6].copy_from_slice(&self.event.to_le_bytes());
        out[6..8].copy_from_slice(&self.value.to_le_bytes());
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < Self::LEN {
            return None;
        }
        let id = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let event = u16::from_le_bytes([buf[4], buf[5]]);
        let value = u16::from_le_bytes([buf[6], buf[7]]);
        Some(Self { id, event, value })
    }
}

/// Sanitize host-supplied port name to safe Plan 9 path characters `[A-Za-z0-9._-]`.
/// Rejects empty strings, `.`, `..`, and embedded `/`.
pub fn sanitize_port_name(raw: &[u8]) -> Option<String> {
    let trimmed_end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let slice = &raw[..trimmed_end];
    if slice.is_empty() || slice == b"." || slice == b".." {
        return None;
    }
    let mut out = String::with_capacity(min(slice.len(), MAX_PORT_NAME_LEN));
    for &b in slice.iter().take(MAX_PORT_NAME_LEN) {
        let ch = match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' => b as char,
            _ => '_',
        };
        out.push(ch);
    }
    if out == "." || out == ".." {
        None
    } else {
        Some(out)
    }
}

/// Fixed-capacity circular byte buffer avoiding per-packet heap churn in IRQ context.
pub struct PortRxRing {
    buf: Vec<u8>,
    head: usize,
    len: usize,
}

impl PortRxRing {
    pub fn with_capacity(cap: usize) -> Self {
        let mut buf = Vec::with_capacity(cap);
        buf.resize(cap, 0);
        Self { buf, head: 0, len: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn free_space(&self) -> usize {
        self.buf.len().saturating_sub(self.len)
    }

    pub fn push_slice(&mut self, src: &[u8]) -> usize {
        let cap = self.buf.len();
        if cap == 0 {
            return 0;
        }
        let n = min(src.len(), self.free_space());
        let tail = (self.head + self.len) % cap;
        let first = min(n, cap - tail);
        self.buf[tail..tail + first].copy_from_slice(&src[..first]);
        if n > first {
            self.buf[..n - first].copy_from_slice(&src[first..n]);
        }
        self.len += n;
        n
    }

    pub fn pop_slice(&mut self, dst: &mut [u8]) -> usize {
        let cap = self.buf.len();
        if cap == 0 || self.len == 0 {
            return 0;
        }
        let n = min(dst.len(), self.len);
        let first = min(n, cap - self.head);
        dst[..first].copy_from_slice(&self.buf[self.head..self.head + first]);
        if n > first {
            dst[first..n].copy_from_slice(&self.buf[..n - first]);
        }
        self.head = (self.head + n) % cap;
        self.len -= n;
        n
    }
}

pub struct PortSlot {
    pub id: u32,
    pub active: bool,
    pub is_console: bool,
    pub host_open: bool,
    pub guest_opens: u32,
    pub name: String,
    pub alias_cc: bool,
    pub rx_ring: PortRxRing,
    pub rx_vq_idx: u16,
    pub tx_vq_idx: u16,
}

impl PortSlot {
    pub fn new(id: u32) -> Self {
        let (rx_vq_idx, tx_vq_idx) = queue_pair_for_port(id);
        Self {
            id,
            active: false,
            is_console: false,
            host_open: false,
            guest_opens: 0,
            name: String::new(),
            alias_cc: false,
            rx_ring: PortRxRing::with_capacity(PORT_RX_RING_CAP),
            rx_vq_idx,
            tx_vq_idx,
        }
    }
}

/// VirtIO 1.2 §5.3.2 queue mapping with multiport enabled.
pub const fn queue_pair_for_port(port_id: u32) -> (u16, u16) {
    if port_id == 0 {
        (0, 1)
    } else {
        let base = 2 * (port_id as u16 + 1);
        (base, base + 1)
    }
}

pub struct VirtioPortController<T: VirtioTransport> {
    transport: T,
    max_ports: u32,
    ctrl_rxq: Virtqueue,          // vq 2
    ctrl_txq: Virtqueue,          // vq 3
    ctrl_tx_buf: RingBufHandle,   // Dedicated 64B control TX arena slice
    ports: Vec<PortSlot>,
    port_rxqs: Vec<Option<Virtqueue>>,
    port_txqs: Vec<Option<Virtqueue>>,
    port_tx_bufs: Vec<Option<RingBufHandle>>,
}

impl<T: VirtioTransport> VirtioPortController<T> {
    /// Initializes a VirtIO Console device in Multiport mode.
    pub fn init(mut transport: T) -> Result<Self> {
        transport.reset();
        transport.acknowledge_driver();

        let offered = transport.read_device_features();
        let required = VIRTIO_F_VERSION_1 | VIRTIO_CONSOLE_F_MULTIPORT;
        if (offered & required) != required {
            transport.set_failed();
            return Err(Error::Enodev);
        }
        let negotiated = required | (offered & VIRTIO_CONSOLE_F_SIZE);
        transport.write_driver_features(negotiated)?;

        let raw_max_ports = transport.read_config_u32(4).unwrap_or(1);
        let max_ports = raw_max_ports.clamp(1, MAX_VIRTIO_PORTS as u32);

        let mut ctrl_rxq = transport.setup_queue(2)?;
        let ctrl_txq = transport.setup_queue(3)?;
        let ctrl_tx_buf = transport.alloc_dma_slice(64)?;

        // Pre-post 8 control receive buffers (64 bytes each) before DRIVER_OK
        for _ in 0..8 {
            let h = transport.alloc_dma_slice(64)?;
            ctrl_rxq.push_device_writable(h)?;
        }

        let mut ports = Vec::with_capacity(max_ports as usize);
        let mut port_rxqs = Vec::with_capacity(max_ports as usize);
        let mut port_txqs = Vec::with_capacity(max_ports as usize);
        let mut port_tx_bufs = Vec::with_capacity(max_ports as usize);

        for id in 0..max_ports {
            let slot = PortSlot::new(id);
            let mut rxq = transport.setup_queue(slot.rx_vq_idx)?;
            let txq = transport.setup_queue(slot.tx_vq_idx)?;
            let tx_buf = transport.alloc_dma_slice(DMA_CHUNK_BYTES)?;
            // Pre-post four 4 KiB RX buffers per port
            for _ in 0..4 {
                let rx_buf = transport.alloc_dma_slice(DMA_CHUNK_BYTES)?;
                rxq.push_device_writable(rx_buf)?;
            }
            ports.push(slot);
            port_rxqs.push(Some(rxq));
            port_txqs.push(Some(txq));
            port_tx_bufs.push(Some(tx_buf));
        }

        transport.set_driver_ok();
        transport.notify_queue(2);

        let mut ctrl = Self {
            transport,
            max_ports,
            ctrl_rxq,
            ctrl_txq,
            ctrl_tx_buf,
            ports,
            port_rxqs,
            port_txqs,
            port_tx_bufs,
        };

        // Announce guest multiport readiness to QEMU / host VMM
        ctrl.send_control_msg(ConsoleControlHdr {
            id: 0,
            event: VIRTIO_CONSOLE_DEVICE_READY,
            value: 1,
        })?;
        ctrl.poll_control_and_data();
        Ok(ctrl)
    }

    pub fn send_control_msg(&mut self, hdr: ConsoleControlHdr) -> Result<()> {
        let bytes = hdr.encode();
        self.transport.dma_write(self.ctrl_tx_buf, 0, &bytes)?;
        self.ctrl_txq.push_device_readable(self.ctrl_tx_buf, ConsoleControlHdr::LEN)?;
        self.transport.notify_queue(3);
        // Reclaim completed TX descriptor boundedly
        self.ctrl_txq.poll_used_bounded(10_000);
        Ok(())
    }

    /// Drains control queue (`vq 2`) and all active port RX queues.
    /// Safe to invoke from both VirtIO IRQ handler and blocking read/write poll paths.
    pub fn poll_control_and_data(&mut self) -> bool {
        let mut woke_any = false;
        let mut pending_replies: Vec<ConsoleControlHdr> = Vec::new();

        while let Some((buf_handle, used_len)) = self.ctrl_rxq.pop_used() {
            let mut scratch = [0u8; 64];
            let n = min(used_len as usize, scratch.len());
            if self.transport.dma_read(buf_handle, 0, &mut scratch[..n]).is_ok() {
                if let Some(hdr) = ConsoleControlHdr::decode(&scratch[..n]) {
                    if (hdr.id as usize) < self.ports.len() {
                        let pid = hdr.id as usize;
                        match hdr.event {
                            VIRTIO_CONSOLE_DEVICE_ADD => {
                                self.ports[pid].active = true;
                                if self.ports[pid].name.is_empty() {
                                    let mut fallback = String::from("port");
                                    let digit = (b'0' + (pid as u8 % 10)) as char;
                                    fallback.push(digit);
                                    self.ports[pid].name = fallback;
                                }
                                pending_replies.push(ConsoleControlHdr {
                                    id: hdr.id,
                                    event: VIRTIO_CONSOLE_PORT_READY,
                                    value: 1,
                                });
                                if let Some(rxq) = self.port_rxqs[pid].as_ref() {
                                    let _ = rxq;
                                    self.transport.notify_queue(self.ports[pid].rx_vq_idx);
                                }
                                woke_any = true;
                            }
                            VIRTIO_CONSOLE_DEVICE_REMOVE => {
                                self.ports[pid].active = false;
                                self.ports[pid].host_open = false;
                                self.ports[pid].alias_cc = false;
                                woke_any = true;
                            }
                            VIRTIO_CONSOLE_CONSOLE_PORT => {
                                self.ports[pid].is_console = hdr.value != 0;
                            }
                            VIRTIO_CONSOLE_PORT_OPEN => {
                                self.ports[pid].host_open = hdr.value != 0;
                                woke_any = true;
                            }
                            VIRTIO_CONSOLE_PORT_NAME => {
                                let name_bytes = &scratch[ConsoleControlHdr::LEN..n];
                                if let Some(clean) = sanitize_port_name(name_bytes) {
                                    self.ports[pid].alias_cc =
                                        clean == "org.sandia.minimega.cc";
                                    self.ports[pid].name = clean;
                                    woke_any = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            let _ = self.ctrl_rxq.push_device_writable(buf_handle);
        }
        self.transport.notify_queue(2);

        for reply in pending_replies {
            let _ = self.send_control_msg(reply);
        }

        // Drain per-port RX queues only while space exists in `rx_ring` (natural VirtIO backpressure)
        for pid in 0..self.ports.len() {
            if !self.ports[pid].active {
                continue;
            }
            let mut reposted = false;
            while self.ports[pid].rx_ring.free_space() >= DMA_CHUNK_BYTES {
                let popped = self.port_rxqs[pid].as_mut().and_then(|q| q.pop_used());
                let Some((buf_h, used_len)) = popped else { break };
                let mut chunk = [0u8; DMA_CHUNK_BYTES];
                let n = min(used_len as usize, DMA_CHUNK_BYTES);
                if n > 0 && self.transport.dma_read(buf_h, 0, &mut chunk[..n]).is_ok() {
                    self.ports[pid].rx_ring.push_slice(&chunk[..n]);
                    woke_any = true;
                }
                if let Some(q) = self.port_rxqs[pid].as_mut() {
                    let _ = q.push_device_writable(buf_h);
                    reposted = true;
                }
            }
            if reposted {
                self.transport.notify_queue(self.ports[pid].rx_vq_idx);
            }
        }

        woke_any
    }

    pub fn write_port_chunk(&mut self, pid: usize, data: &[u8]) -> Result<usize> {
        if pid >= self.ports.len() || !self.ports[pid].active {
            return Err(Error::Ehungup);
        }
        let n = min(data.len(), DMA_CHUNK_BYTES);
        let tx_buf = self.port_tx_bufs[pid].ok_or(Error::Eio)?;
        self.transport.dma_write(tx_buf, 0, &data[..n])?;
        let tx_vq_idx = self.ports[pid].tx_vq_idx;
        let txq = self.port_txqs[pid].as_mut().ok_or(Error::Eio)?;
        txq.push_device_readable(tx_buf, n)?;
        self.transport.notify_queue(tx_vq_idx);
        txq.poll_used_bounded(50_000);
        Ok(n)
    }
}
```

### 2.4 Symmetric `x86_64` & `aarch64` Probe Wiring

To guarantee strict 1:1 parity across `x86_64` (`q35`) and `aarch64` (`virt`):
* **`port/src/virtio_pci.rs` & `port/src/virtio_mmio.rs`:** Match PCI Vendor `0x1AF4`, Device `0x1043` (modern) / `0x1003` (transitional) and VirtIO MMIO `DeviceID == 3`.
* **No UART Collision:** On `aarch64` (`virt`), `#c` (`/dev/cons`) remains bound to the hardware PL011 UART (`0x0900_0000`), and on `x86_64` (`q35`), `#c` remains bound to COM1 (`0x3F8`). Adding `-device virtio-serial-pci` in QEMU exclusively feeds `devvirtioport.rs` (`#P`), never hijacking kernel serial boot logs!

---

## 3. Pure-Rust `r9-cc` Wire Protocol & Daemon (`sys/src/cmd/r9-cc/`)

### 3.1 Dual-Mode Framing Specification (`MMCC` Binary + NDJSON Socket Mode)

`r9-cc` peeks at the first byte of each incoming frame on `/dev/virtio-ports/cc` (using a persistent buffered reader so partial VirtIO chunks reassemble cleanly across 4 KB boundaries):

#### Mode A — Binary `MMCC` Packet Framing (First Byte `== b'M'`, Magic `*b"MMCC"`)
Used by `minimega` host bridges and binary `file_put`/`file_get` transfers with zero Base64 overhead:

```text
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                    Magic = "MMCC" (4B)                        |  0..4
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|  Version = 1  |    Opcode     |         Flags (u16 LE)        |  4..8
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                      Command ID (u64 LE)                      |  8..16
|                                                               |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     Payload Length (u32 LE)                   |  16..20
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     Payload (0 .. 16 MiB)                     |  20..20+N
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
```

* **Opcodes:**
  * `OP_PING (0x01)`: Empty payload $\to$ replies `OP_RESP (0x80)` with `exit_code = 0`, `stdout = "PONG <arch> <hostname>\n"`.
  * `OP_EXEC (0x02)`: UTF-8 command string; `Flags & FLAG_BACKGROUND (0x0001)` spawns detached and returns `stdout = "<pid>\n"` immediately without blocking on child FDs.
  * `OP_FILE_PUT (0x03)`: `rel_path_len[2 LE] || mode[4 LE] || rel_path[..] || raw_bytes[..]` $\to$ writes atomically under `/tmp/miniccc/files/<sanitized_rel_path>` (or explicit allowed testbed roots `/tmp/` and `/usr/` when `FLAG_ABS_TESTBED (0x0002)` is set).
  * `OP_FILE_GET (0x04)`: UTF-8 guest path $\to$ returns raw file contents in `stdout` field of `OP_RESP` (or `exit_code = 1` + error text in `stderr`).
  * `OP_KILL (0x05)`: `pid[4 LE]` $\to$ writes `"kill"` to `/proc/<pid>/note` (native Plan 9 process termination—zero POSIX signals!).
  * `OP_RESP (0x80)`: `exit_code[4 i32 LE] || stdout_len[4 u32 LE] || stderr_len[4 u32 LE] || stdout[..] || stderr[..]`.

#### Mode B — Single-Line NDJSON Framing (First Byte `== b'{'`)
Used by `cargo xtask test-cc`, `cargo xtask test-mig`, and human debugging via `socat - UNIX-CONNECT:/tmp/r9-cc0.sock`:
* **Request (`\n`-terminated):**
  ```json
  {"id":1,"op":"exec","cmd":"beacon -r cpu:mig -p 564 &","bg":true}
  {"id":2,"op":"exec","cmd":"cat /dev/virtio-ports/ctl","bg":false}
  {"id":3,"op":"put","path":"mig_check.rc","data":"#!/bin/rc\nls /srv\n"}
  {"id":4,"op":"kill","pid":42}
  ```
* **Response (`\n`-terminated):**
  ```json
  {"id":2,"code":0,"stdout":"port 1 name=org.sandia.minimega.cc guest_open=1 host_open=1 rx_queued=0\n","stderr":""}
  ```

---

### 3.2 Complete `#![forbid(unsafe_code)]` Crate Implementation (`sys/src/cmd/r9-cc/`)

```text
sys/src/cmd/r9-cc/
├── Cargo.toml
└── src/
    ├── main.rs        # Daemon loop, reconnect resilience, CLI flags
    ├── wire.rs        # MMCC binary codec + zero-dependency NDJSON parser/encoder
    └── exec_r9.rs     # Plan 9 /bin/rc spill (>96B), backgrounding, /proc/<pid>/note kill, path jail
```

#### `sys/src/cmd/r9-cc/Cargo.toml`
```toml
[package]
name = "r9-cc"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Pure-Rust out-of-band minimega & xtask cluster command responder over /dev/virtio-ports/cc"
license = "MIT OR Apache-2.0"

[dependencies]
# Zero external crate dependencies: builds cleanly via `cargo -Zbuild-std` against `sys/src/libstd_r9/`
```

#### `sys/src/cmd/r9-cc/src/wire.rs`
```rust
// sys/src/cmd/r9-cc/src/wire.rs
#![forbid(unsafe_code)]

use std::io::{self, BufRead, Read, Write};

pub const PROTOCOL_MAGIC: [u8; 4] = *b"MMCC";
pub const PROTOCOL_VERSION: u8 = 1;
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024; // 16 MiB cap

pub const OP_PING: u8 = 0x01;
pub const OP_EXEC: u8 = 0x02;
pub const OP_FILE_PUT: u8 = 0x03;
pub const OP_FILE_GET: u8 = 0x04;
pub const OP_KILL: u8 = 0x05;
pub const OP_RESP: u8 = 0x80;

pub const FLAG_BACKGROUND: u16 = 0x0001;
pub const FLAG_ABS_TESTBED: u16 = 0x0002;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireFormat {
    BinaryMmcc,
    Ndjson,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CcRequest {
    Ping { id: u64 },
    Exec { id: u64, cmd: String, background: bool },
    FilePut { id: u64, path: String, mode: u32, data: Vec<u8>, allow_testbed_abs: bool },
    FileGet { id: u64, path: String },
    Kill { id: u64, pid: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CcResponse {
    pub id: u64,
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Reads either a binary `MMCC` packet or a newline-delimited JSON object from `reader`.
pub fn read_next_request<R: BufRead>(reader: &mut R) -> io::Result<(WireFormat, CcRequest)> {
    // Skip any stray whitespace/newlines between NDJSON lines without consuming 'M'
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "virtio port EOF"));
        }
        match buf[0] {
            b'\n' | b'\r' | b' ' | b'\t' => {
                reader.consume(1);
            }
            b'{' => {
                let mut line = String::new();
                let n = reader.read_line(&mut line)?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "virtio port EOF"));
                }
                if line.len() > MAX_FRAME_BYTES {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "NDJSON exceeds 16 MiB"));
                }
                let req = parse_ndjson_request(line.trim())?;
                return Ok((WireFormat::Ndjson, req));
            }
            b'M' => {
                let req = read_binary_mmcc(reader)?;
                return Ok((WireFormat::BinaryMmcc, req));
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unrecognized frame lead byte: 0x{other:02x}"),
                ));
            }
        }
    }
}

fn read_binary_mmcc<R: Read>(reader: &mut R) -> io::Result<CcRequest> {
    let mut hdr = [0u8; 20];
    reader.read_exact(&mut hdr)?;
    if hdr[0..4] != PROTOCOL_MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad MMCC magic"));
    }
    if hdr[4] != PROTOCOL_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported MMCC version"));
    }
    let opcode = hdr[5];
    let flags = u16::from_le_bytes([hdr[6], hdr[7]]);
    let id = u64::from_le_bytes([
        hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
    ]);
    let payload_len = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]) as usize;
    if payload_len > MAX_FRAME_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "MMCC frame exceeds 16 MiB cap"));
    }
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        reader.read_exact(&mut payload)?;
    }

    match opcode {
        OP_PING => Ok(CcRequest::Ping { id }),
        OP_EXEC => {
            let cmd = String::from_utf8(payload)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "OP_EXEC invalid UTF-8"))?;
            Ok(CcRequest::Exec {
                id,
                cmd,
                background: (flags & FLAG_BACKGROUND) != 0,
            })
        }
        OP_FILE_PUT => {
            if payload.len() < 6 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "OP_FILE_PUT truncated"));
            }
            let path_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
            let mode = u32::from_le_bytes([payload[2], payload[3], payload[4], payload[5]]);
            let path_end = 6usize
                .checked_add(path_len)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "path_len overflow"))?;
            if payload.len() < path_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "OP_FILE_PUT path OOB"));
            }
            let path = std::str::from_utf8(&payload[6..path_end])
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "OP_FILE_PUT path UTF-8"))?
                .to_owned();
            let data = payload[path_end..].to_vec();
            Ok(CcRequest::FilePut {
                id,
                path,
                mode,
                data,
                allow_testbed_abs: (flags & FLAG_ABS_TESTBED) != 0,
            })
        }
        OP_FILE_GET => {
            let path = String::from_utf8(payload)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "OP_FILE_GET UTF-8"))?;
            Ok(CcRequest::FileGet { id, path })
        }
        OP_KILL => {
            if payload.len() < 4 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "OP_KILL truncated"));
            }
            let pid = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
            Ok(CcRequest::Kill { id, pid })
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown MMCC opcode 0x{other:02x}"),
        )),
    }
}

pub fn write_response<W: Write>(
    writer: &mut W,
    fmt: WireFormat,
    resp: &CcResponse,
) -> io::Result<()> {
    match fmt {
        WireFormat::BinaryMmcc => write_binary_response(writer, resp),
        WireFormat::Ndjson => write_ndjson_response(writer, resp),
    }
}

fn write_binary_response<W: Write>(writer: &mut W, resp: &CcResponse) -> io::Result<()> {
    let total = 12usize
        .checked_add(resp.stdout.len())
        .and_then(|n| n.checked_add(resp.stderr.len()))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "response size overflow"))?;
    if total > MAX_FRAME_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "response exceeds 16 MiB"));
    }

    let mut hdr = [0u8; 20];
    hdr[0..4].copy_from_slice(&PROTOCOL_MAGIC);
    hdr[4] = PROTOCOL_VERSION;
    hdr[5] = OP_RESP;
    hdr[6..8].copy_from_slice(&0u16.to_le_bytes());
    hdr[8..16].copy_from_slice(&resp.id.to_le_bytes());
    hdr[16..20].copy_from_slice(&(total as u32).to_le_bytes());

    let mut meta = [0u8; 12];
    meta[0..4].copy_from_slice(&resp.exit_code.to_le_bytes());
    meta[4..8].copy_from_slice(&(resp.stdout.len() as u32).to_le_bytes());
    meta[8..12].copy_from_slice(&(resp.stderr.len() as u32).to_le_bytes());

    writer.write_all(&hdr)?;
    writer.write_all(&meta)?;
    if !resp.stdout.is_empty() {
        writer.write_all(&resp.stdout)?;
    }
    if !resp.stderr.is_empty() {
        writer.write_all(&resp.stderr)?;
    }
    writer.flush()
}

/// Minimal zero-dependency NDJSON serializer & field extractor for xtask socket control.
fn write_ndjson_response<W: Write>(writer: &mut W, resp: &CcResponse) -> io::Result<()> {
    let stdout_lossy = String::from_utf8_lossy(&resp.stdout);
    let stderr_lossy = String::from_utf8_lossy(&resp.stderr);
    let mut line = String::with_capacity(64 + stdout_lossy.len() + stderr_lossy.len());
    line.push_str("{\"id\":");
    line.push_str(&resp.id.to_string());
    line.push_str(",\"code\":");
    line.push_str(&resp.exit_code.to_string());
    line.push_str(",\"stdout\":\"");
    json_escape_into(&stdout_lossy, &mut line);
    line.push_str("\",\"stderr\":\"");
    json_escape_into(&stderr_lossy, &mut line);
    line.push_str("\"}\n");
    writer.write_all(line.as_bytes())?;
    writer.flush()
}

fn json_escape_into(src: &str, out: &mut String) {
    for ch in src.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
}

fn parse_ndjson_request(line: &str) -> io::Result<CcRequest> {
    let id = extract_json_u64(line, "id").unwrap_or(0);
    let op = extract_json_str(line, "op")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "NDJSON missing 'op'"))?;
    match op.as_str() {
        "ping" => Ok(CcRequest::Ping { id }),
        "exec" => {
            let cmd = extract_json_str(line, "cmd").ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "NDJSON exec missing 'cmd'")
            })?;
            let background = extract_json_bool(line, "bg").unwrap_or(false);
            Ok(CcRequest::Exec { id, cmd, background })
        }
        "put" => {
            let path = extract_json_str(line, "path").ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "NDJSON put missing 'path'")
            })?;
            let data = extract_json_str(line, "data").unwrap_or_default().into_bytes();
            let allow_testbed_abs = extract_json_bool(line, "abs").unwrap_or(false);
            Ok(CcRequest::FilePut { id, path, mode: 0o755, data, allow_testbed_abs })
        }
        "get" => {
            let path = extract_json_str(line, "path").ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "NDJSON get missing 'path'")
            })?;
            Ok(CcRequest::FileGet { id, path })
        }
        "kill" => {
            let pid = extract_json_u64(line, "pid").ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "NDJSON kill missing 'pid'")
            })? as u32;
            Ok(CcRequest::Kill { id, pid })
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown NDJSON op '{other}'"),
        )),
    }
}

fn find_key_value<'a>(src: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let idx = src.find(&needle)?;
    let after_key = src[idx + needle.len()..].trim_start();
    let after_colon = after_key.strip_prefix(':')?.trim_start();
    Some(after_colon)
}

fn extract_json_str(src: &str, key: &str) -> Option<String> {
    let rest = find_key_value(src, key)?.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn extract_json_u64(src: &str, key: &str) -> Option<u64> {
    let rest = find_key_value(src, key)?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn extract_json_bool(src: &str, key: &str) -> Option<bool> {
    let rest = find_key_value(src, key)?;
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}
```

#### `sys/src/cmd/r9-cc/src/exec_r9.rs`
```rust
// sys/src/cmd/r9-cc/src/exec_r9.rs
#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use crate::wire::{CcRequest, CcResponse};

/// Plan r9 `sys_exec` limits individual argv entries to 128 bytes.
/// Anything over 96 bytes (or multi-line scripts) spills cleanly to `/tmp/miniccc/cmd_<id>.rc`.
pub const INLINE_ARG_LIMIT: usize = 96;
pub const STAGING_ROOT: &str = "/tmp/miniccc";
pub const FILES_ROOT: &str = "/tmp/miniccc/files";

/// Rejects `..`, root escapes, or empty targets when staging files from `cc send`.
pub fn sanitize_under_root(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if out == root { None } else { Some(out) }
}

pub fn handle_request(req: CcRequest) -> CcResponse {
    match req {
        CcRequest::Ping { id } => {
            let sysname = fs::read_to_string("/dev/sysname")
                .unwrap_or_else(|_| String::from("r9-node"));
            let msg = format!("PONG {} {}\n", std::env::consts::ARCH, sysname.trim());
            CcResponse {
                id,
                exit_code: 0,
                stdout: msg.into_bytes(),
                stderr: Vec::new(),
            }
        }
        CcRequest::Exec { id, cmd, background } => run_rc_command(id, &cmd, background),
        CcRequest::FilePut { id, path, mode: _, data, allow_testbed_abs } => {
            stage_file(id, &path, &data, allow_testbed_abs)
        }
        CcRequest::FileGet { id, path } => read_guest_file(id, &path),
        CcRequest::Kill { id, pid } => kill_plan9_proc(id, pid),
    }
}

fn run_rc_command(id: u64, cmd_str: &str, background: bool) -> CcResponse {
    let _ = fs::create_dir_all(STAGING_ROOT);

    let needs_spill = cmd_str.len() > INLINE_ARG_LIMIT || cmd_str.contains('\n');
    let mut temp_script: Option<PathBuf> = None;

    let mut command = Command::new("/bin/rc");
    if needs_spill {
        let script_path = PathBuf::from(format!("{STAGING_ROOT}/cmd_{id}.rc"));
        if let Err(e) = fs::write(&script_path, cmd_str.as_bytes()) {
            return CcResponse {
                id,
                exit_code: 1,
                stdout: Vec::new(),
                stderr: format!("spill script write failed: {e}\n").into_bytes(),
            };
        }
        command.arg(&script_path);
        if !background {
            temp_script = Some(script_path);
        }
    } else {
        command.arg("-c").arg(cmd_str);
    }

    if background {
        // Detach stdio to `/dev/null` so background daemons (`migd &`, `beacon &`)
        // never hold `Command::output()` pipes open!
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        match command.spawn() {
            Ok(child) => CcResponse {
                id,
                exit_code: 0,
                stdout: format!("{}\n", child.id()).into_bytes(),
                stderr: Vec::new(),
            },
            Err(e) => CcResponse {
                id,
                exit_code: 1,
                stdout: Vec::new(),
                stderr: format!("spawn /bin/rc failed: {e}\n").into_bytes(),
            },
        }
    } else {
        let output = command.output();
        if let Some(ref p) = temp_script {
            let _ = fs::remove_file(p);
        }
        match output {
            Ok(out) => CcResponse {
                id,
                exit_code: out.status.code().unwrap_or(1),
                stdout: out.stdout,
                stderr: out.stderr,
            },
            Err(e) => CcResponse {
                id,
                exit_code: 1,
                stdout: Vec::new(),
                stderr: format!("exec /bin/rc failed: {e}\n").into_bytes(),
            },
        }
    }
}

fn stage_file(id: u64, rel_or_abs: &str, data: &[u8], allow_testbed_abs: bool) -> CcResponse {
    let target = if allow_testbed_abs && rel_or_abs.starts_with("/tmp/") {
        sanitize_under_root(Path::new("/tmp"), rel_or_abs.trim_start_matches("/tmp/"))
    } else {
        sanitize_under_root(Path::new(FILES_ROOT), rel_or_abs)
    };

    let Some(dest) = target else {
        return CcResponse {
            id,
            exit_code: 1,
            stdout: Vec::new(),
            stderr: b"Eperm: rejected path traversal outside /tmp/miniccc/files\n".to_vec(),
        };
    };

    if let Some(parent) = dest.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return CcResponse {
                id,
                exit_code: 1,
                stdout: Vec::new(),
                stderr: format!("mkdir failed: {e}\n").into_bytes(),
            };
        }
    }

    match File::create(&dest).and_then(|mut f| f.write_all(data)) {
        Ok(()) => CcResponse {
            id,
            exit_code: 0,
            stdout: format!("{}\n", dest.display()).into_bytes(),
            stderr: Vec::new(),
        },
        Err(e) => CcResponse {
            id,
            exit_code: 1,
            stdout: Vec::new(),
            stderr: format!("write {} failed: {e}\n", dest.display()).into_bytes(),
        },
    }
}

fn read_guest_file(id: u64, path: &str) -> CcResponse {
    match fs::read(path) {
        Ok(bytes) => CcResponse {
            id,
            exit_code: 0,
            stdout: bytes,
            stderr: Vec::new(),
        },
        Err(e) => CcResponse {
            id,
            exit_code: 1,
            stdout: Vec::new(),
            stderr: format!("read {path} failed: {e}\n").into_bytes(),
        },
    }
}

/// Plan 9 native termination: write `"kill"` to `/proc/<pid>/note`.
fn kill_plan9_proc(id: u64, pid: u32) -> CcResponse {
    let note_path = format!("/proc/{pid}/note");
    match fs::write(&note_path, b"kill") {
        Ok(()) => CcResponse {
            id,
            exit_code: 0,
            stdout: format!("killed {pid}\n").into_bytes(),
            stderr: Vec::new(),
        },
        Err(e) => CcResponse {
            id,
            exit_code: 1,
            stdout: Vec::new(),
            stderr: format!("write {note_path} failed: {e}\n").into_bytes(),
        },
    }
}
```

#### `sys/src/cmd/r9-cc/src/main.rs`
```rust
// sys/src/cmd/r9-cc/src/main.rs
#![forbid(unsafe_code)]

mod exec_r9;
mod wire;

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufReader, ErrorKind};
use std::thread;
use std::time::Duration;

const DEFAULT_CC_PORT: &str = "/dev/virtio-ports/cc";

fn main() {
    let port_path = env::args()
        .nth(1)
        .unwrap_or_else(|| String::from(DEFAULT_CC_PORT));

    let _ = fs::create_dir_all(exec_r9::FILES_ROOT);

    loop {
        let file = match OpenOptions::new().read(true).write(true).open(&port_path) {
            Ok(f) => f,
            Err(_) => {
                // Port may not be hot-plugged or bound yet during early /rc/bin/cpurc boot
                thread::sleep(Duration::from_millis(250));
                continue;
            }
        };

        let Ok(mut writer) = file.try_clone() else {
            thread::sleep(Duration::from_millis(250));
            continue;
        };
        let mut reader = BufReader::with_capacity(8192, file);

        loop {
            match wire::read_next_request(&mut reader) {
                Ok((fmt, req)) => {
                    let resp = exec_r9::handle_request(req);
                    if wire::write_response(&mut writer, fmt, &resp).is_err() {
                        break; // Host disconnected chardev socket; re-open cleanly
                    }
                }
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                    // Host closed UNIX socket between test stages; sleep briefly & re-open
                    thread::sleep(Duration::from_millis(100));
                    break;
                }
                Err(e) => {
                    eprintln!("r9-cc: framing error on {port_path}: {e}");
                    thread::sleep(Duration::from_millis(100));
                    break;
                }
            }
        }
    }
}
```

---

## 4. Build Pipeline, Boot Wiring & `minimega` Integration

### 4.1 `xtask` & `initrd` Registration
1. **`xtask/src/std_build.rs`:** Add `"r9-cc"` to the userland `std` manifest table so:
   ```sh
   cargo xtask std --arch x86-64 --program r9-cc
   cargo xtask std --arch aarch64 --program r9-cc
   ```
   compiles `sys/src/cmd/r9-cc/` against `sys/src/libstd_r9/` and links native static ELF64 via `rust-lld`, producing `target/std/{x86_64,aarch64}/r9-cc.elf` installed directly at `/bin/r9-cc` inside `r9-bootproto.cpio`.
2. **Early Boot Binding (`/rc/bin/cpurc` & `/rc/bin/termrc`):**
   ```rc
   # Bind VirtIO Multiport Console (#P) if present and launch out-of-band cluster responder
   if(test -e '#P/virtio-ports/ctl') {
       bind -a '#P' /dev
       if(test -e /dev/virtio-ports/cc) {
           /bin/r9-cc /dev/virtio-ports/cc &
       }
   }
   ```

### 4.2 QEMU & `minimega` Topology Snippet (`cluster_topology.mm`)
In `cluster_topology.mm` (for all 12 nodes: `da01`, `fossil01`, `venti01..03`, `cpu01..06`, `term01..02`) and in `xtask/src/test_cc.rs`, attach the VirtIO serial controller and named `cc` port:

```text
# x86_64 (q35) & aarch64 (virt PCIe) symmetric QEMU arguments:
-device virtio-serial-pci,id=vser0 \
-chardev socket,id=cc0,path=/tmp/r9-cc-cpu01.sock,server=on,wait=off \
-device virtserialport,bus=vser0.0,nr=1,chardev=cc0,name=org.sandia.minimega.cc
```

Because `devvirtioport.rs` aliases `org.sandia.minimega.cc` $\to$ `/dev/virtio-ports/cc`, **the exact same `/bin/r9-cc` image** works unchanged under both Sandia `minimega` and standalone `cargo xtask` UNIX socket harnesses!

---

## 5. TDD Implementation Sequence & Exit Gates (`RED` $\to$ Implement $\to$ `2x GREEN`)

### Step-by-Step Landing Order
1. **Step M.1a (Host Unit Tests — `RED` $\to$ `GREEN`):**
   * Add `ConsoleControlHdr`, `sanitize_port_name`, `PortRxRing`, and `queue_pair_for_port` unit tests in `port/src/devvirtioport.rs`.
   * Add `wire.rs` (`MMCC` binary + NDJSON roundtrip, 16 MiB cap, partial-read reassembly) and `exec_r9.rs` (`sanitize_under_root` traversal rejection) host unit tests in `sys/src/cmd/r9-cc/`.
2. **Step M.1b (Kernel Driver & Owner Diff Review):**
   * Wire `VirtioPortController` into `port/src/devvirtioport.rs`, register `#P` in `port/src/dev.rs`, and hook PCI/MMIO device ID `3` discovery in `{x86_64,aarch64}` VirtIO bus enumeration.
   * **Pause for mandatory owner diff review on `port/src/` changes** and verify `UNSAFE-AUDIT.md` remains untouched (zero new `unsafe` blocks).
3. **Step M.1c (`r9-cc` Native ELF64 Build & Symmetric QEMU Gate — `2x GREEN`):**
   * Add `xtask/src/test_cc.rs` (`cargo xtask test-cc --arch x86-64` and `--arch aarch64`) and Nix check derivations `.#gate-r9-cc-x64` and `.#gate-r9-cc-arm64` in `flake.nix`.

### Mandatory Exit Gate Matrix

| Gate ID | Command | Assertions Pinned | Symmetry Requirement |
|---|---|---|---|
| **M1-G1** | `cargo xtask check` | Zero `unsafe` in `port/src/devvirtioport.rs` & `sys/src/cmd/r9-cc/`; `clippy -D warnings` clean; `UNSAFE-AUDIT.md` 1:1 lockstep. | Host workspace |
| **M1-G2** | `cargo xtask test` | 1. `virtioport_queue_mapping_matches_virtio_1_2_spec` (`port 0 -> (0,1)`, `ctrl -> (2,3)`, `port 1 -> (4,5)`)<br>2. `virtioport_sanitize_rejects_dotdot_nul_and_slashes`<br>3. `virtioport_rx_ring_wraparound_preserves_byte_order`<br>4. `r9_cc_mmcc_and_ndjson_roundtrip_and_16mib_cap`<br>5. `r9_cc_file_put_rejects_parent_and_root_escape` | Host unit suite (`2x GREEN`) |
| **M1-G3** | `cargo xtask test-cc --arch x86-64`<br>`cargo xtask test-cc --arch aarch64` | Boots `-smp 2` QEMU VM with `virtio-serial-pci` bound to host UNIX socket and executes 6 live transactions:<br>1. `OP_PING` returns `"PONG <arch> ..."`<br>2. `OP_FILE_PUT` with `"../../bin/rc"` fails with `Eperm` (`code = 1`)<br>3. `OP_FILE_PUT` stages a 256-byte script `test.rc` into `/tmp/miniccc/files/test.rc` and `OP_FILE_GET` reads back matching BLAKE3 digest<br>4. `OP_EXEC` with a 300-byte command spills to `/tmp/miniccc/cmd_<id>.rc`, executes via `/bin/rc`, returns `code = 0`, and cleans up temp script<br>5. `OP_EXEC` (`FLAG_BACKGROUND`) launches a loop process without blocking, returns `<pid>`, and `OP_KILL` terminates `<pid>` cleanly via `/proc/<pid>/note`<br>6. Host disconnects and reconnects UNIX socket mid-run; `r9-cc` handles EOF and serves subsequent NDJSON request without panic or hang. | Must pass `2x GREEN` on **both** `x86_64` (`q35`) and `aarch64` (`virt`) |

---

## 6. Files Touched Summary

* `port/src/devvirtioport.rs` *(New — `#![forbid(unsafe_code)]`, owner diff review required)*
* `port/src/dev.rs` & `port/src/lib.rs` *(Register `#P` device table entry — owner diff review required)*
* `port/src/virtio_pci.rs` & `port/src/virtio_mmio.rs` *(Match VirtIO Device ID `3` — owner diff review required)*
* `sys/src/cmd/r9-cc/Cargo.toml` *(New — zero external crate deps)*
* `sys/src/cmd/r9-cc/src/{main.rs,wire.rs,exec_r9.rs}` *(New — `#![forbid(unsafe_code)]`)*
* `xtask/src/{std_build.rs,test_cc.rs,main.rs}` *(Register `r9-cc` native-ELF64 target + `test-cc` QEMU socket harness)*
* `flake.nix` *(Add `.#gate-r9-cc-x64` and `.#gate-r9-cc-arm64`)*