//! Tier-2C audit tests for `port::devaudio` and `port::devvirtioport`:
//! - Streaming `read(..., u64::MAX)` (`sys_read` / `namec::pread(..., None)`)
//!   on `/dev/audioctl`, `/dev/audiostat`, `/dev/virtio-ports`, and
//!   `/dev/virtio-ports/ctl` advances `c.offset` instead of returning 0 bytes.
//! - `VirtioPortDevice::open` rolls back `guest_opens` if `PORT_OPEN(1)` fails
//!   to transmit so a retry still notifies the host.
//! - `qid_port_id` rejects 64-bit paths with stray upper bits instead of
//!   truncating to `u32` and aliasing port 0.
//! - `VirtioPortDevice::poll` clamps `recv_control` length, bounds control-queue
//!   spin per poll, and prevents duplicate active names on `DEVICE_ADD`.

use port::Result;
use port::dat::{ORDWR, OREAD};
use port::devaudio::{
    AudioDevice, AudioDmaBackend, AudioSettings, DmaProgress, DmaWindow, PcmFormat, RECORD_LEN,
};
use port::devvirtioport::{
    ConsoleControlHdr, MockVirtioPortBackend, QID_CC_ALIAS_BIT, QID_PORT_BASE,
    VIRTIO_CONSOLE_DEVICE_ADD, VIRTIO_CONSOLE_PORT_NAME, VIRTIO_CONSOLE_PORT_OPEN,
    VirtioPortBackend, VirtioPortDevice, encode_control, qid_port_id,
};

#[derive(Default)]
struct DummyAudio;

impl AudioDmaBackend for DummyAudio {
    fn service(&mut self, _pcm: DmaWindow<'_>, _format: PcmFormat) -> Result<DmaProgress> {
        Ok(DmaProgress::default())
    }
}

#[test]
fn devaudio_streaming_u64_max_reads_audioctl_and_audiostat() {
    let mut dev = AudioDevice::with_settings(DummyAudio, AudioSettings::default(), 256).unwrap();
    let root = dev.attach();

    let mut ctl = dev.open(&dev.walk(&root, b"audioctl").unwrap(), OREAD).unwrap();
    let mut streamed = Vec::new();
    let mut chunk = [0u8; 8];
    loop {
        let n = dev.read(&mut ctl, &mut chunk, u64::MAX).unwrap() as usize;
        if n == 0 {
            break;
        }
        streamed.extend_from_slice(&chunk[..n]);
    }
    let mut ctl0 = dev.open(&dev.walk(&root, b"audioctl").unwrap(), OREAD).unwrap();
    let mut whole = [0u8; 256];
    let expected_len = dev.read(&mut ctl0, &mut whole, 0).unwrap() as usize;
    assert!(expected_len > 0);
    assert_eq!(streamed, &whole[..expected_len]);

    // Binary audiostat streamed via `u64::MAX` in 16-byte slices.
    let mut stat = dev.open(&dev.walk(&root, b"audiostat").unwrap(), OREAD).unwrap();
    let mut stat_bytes = Vec::new();
    let mut chunk16 = [0u8; 16];
    loop {
        let n = dev.read(&mut stat, &mut chunk16, u64::MAX).unwrap() as usize;
        if n == 0 {
            break;
        }
        stat_bytes.extend_from_slice(&chunk16[..n]);
    }
    assert_eq!(stat_bytes.len(), RECORD_LEN);

    // Near-`u64::MAX` explicit pread offset must return 0 without `offset + n` overflow.
    assert_eq!(dev.read(&mut stat, &mut chunk16, u64::MAX - 1).unwrap(), 0);
}

#[test]
fn devvirtioport_streaming_u64_max_reads_dir_and_ctl() {
    let mut dev = VirtioPortDevice::new(MockVirtioPortBackend::new()).unwrap();
    dev.backend_mut().push_control_event(1, VIRTIO_CONSOLE_DEVICE_ADD, 0);
    dev.poll();

    let root = dev.attach();
    let mut dir = dev.open(&root, OREAD).unwrap();
    let mut dir_bytes = Vec::new();
    let mut chunk = [0u8; 32];
    loop {
        let n = dev.read(&mut dir, &mut chunk, u64::MAX).unwrap() as usize;
        if n == 0 {
            break;
        }
        dir_bytes.extend_from_slice(&chunk[..n]);
    }
    assert!(!dir_bytes.is_empty(), "streaming directory read returned 0 bytes");

    let mut ctl = dev.open(&dev.walk(&root, b"ctl").unwrap(), OREAD).unwrap();
    let mut ctl_bytes = Vec::new();
    loop {
        let n = dev.read(&mut ctl, &mut chunk, u64::MAX).unwrap() as usize;
        if n == 0 {
            break;
        }
        ctl_bytes.extend_from_slice(&chunk[..n]);
    }
    let text = String::from_utf8(ctl_bytes).unwrap();
    assert!(text.contains("port1"), "streaming ctl read missed port1: {text:?}");
}

struct FaultyPortBackend {
    inner: MockVirtioPortBackend,
    fail_port_open: bool,
    oversize_recv_once: bool,
}

impl VirtioPortBackend for FaultyPortBackend {
    fn send_control(&mut self, hdr: ConsoleControlHdr, payload: &[u8]) -> Result<()> {
        if self.fail_port_open && hdr.event == VIRTIO_CONSOLE_PORT_OPEN && hdr.value == 1 {
            return Err("mock: control TX queue full");
        }
        self.inner.send_control(hdr, payload)
    }

    fn write_port(&mut self, port_id: u32, data: &[u8]) -> Result<usize> {
        self.inner.write_port(port_id, data)
    }

    fn read_port(&mut self, port_id: u32, buf: &mut [u8]) -> Result<usize> {
        self.inner.read_port(port_id, buf)
    }

    fn recv_control(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
        if self.oversize_recv_once {
            self.oversize_recv_once = false;
            return Ok(Some(buf.len() + 64));
        }
        self.inner.recv_control(buf)
    }
}

#[test]
fn devvirtioport_open_rolls_back_guest_opens_on_control_tx_failure() {
    let backend = FaultyPortBackend {
        inner: MockVirtioPortBackend::new(),
        fail_port_open: false,
        oversize_recv_once: false,
    };
    let mut dev = VirtioPortDevice::new(backend).unwrap();
    dev.backend_mut().inner.push_control_event(1, VIRTIO_CONSOLE_DEVICE_ADD, 0);
    dev.poll();

    let root = dev.attach();
    let walked = dev.walk(&root, b"port1").unwrap();

    // First open fails to transmit `PORT_OPEN(1)`.
    dev.backend_mut().fail_port_open = true;
    assert!(dev.open(&walked, ORDWR).is_err());
    assert!(
        !dev.port(1).unwrap().guest_open(),
        "failed open left guest_opens > 0 on port 1"
    );

    // Retry succeeds and MUST still send `PORT_OPEN(1)` to the host!
    dev.backend_mut().fail_port_open = false;
    let ch = dev.open(&walked, ORDWR).unwrap();
    assert!(dev.port(1).unwrap().guest_open());
    assert_eq!(
        dev.backend().inner.last_control().unwrap().header,
        ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_PORT_OPEN, value: 1 }
    );
    dev.close(&ch);
}

#[test]
fn devvirtioport_qid_high_bits_oversize_recv_and_duplicate_add_name_are_guarded() {
    // High 32 bits must not truncate to port 0.
    assert_eq!(qid_port_id(QID_PORT_BASE), Some(0));
    assert_eq!(qid_port_id(QID_PORT_BASE + (1u64 << 32)), None);
    assert_eq!(qid_port_id(QID_CC_ALIAS_BIT), Some(0));
    assert_eq!(qid_port_id(QID_CC_ALIAS_BIT | (1u64 << 32)), None);
    assert_eq!(qid_port_id(QID_CC_ALIAS_BIT | 0x100), None);

    // Oversized `recv_control` return value in `poll()` must not panic on `&buf[..n]`.
    let backend = FaultyPortBackend {
        inner: MockVirtioPortBackend::new(),
        fail_port_open: false,
        oversize_recv_once: true,
    };
    let mut dev = VirtioPortDevice::new(backend).unwrap();
    let _ = dev.poll();

    // Pre-naming inactive port 2 "dup", then activating & naming port 1 "dup",
    // then activating port 2 via `DEVICE_ADD` must not create two active ports named "dup".
    let name_p2 =
        encode_control(ConsoleControlHdr { id: 2, event: VIRTIO_CONSOLE_PORT_NAME, value: 0 }, b"dup");
    dev.handle_control(&name_p2).unwrap();

    dev.backend_mut().inner.push_control_event(1, VIRTIO_CONSOLE_DEVICE_ADD, 0);
    dev.poll();
    let name_p1 =
        encode_control(ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_PORT_NAME, value: 0 }, b"dup");
    dev.handle_control(&name_p1).unwrap();

    dev.backend_mut().inner.push_control_event(2, VIRTIO_CONSOLE_DEVICE_ADD, 0);
    dev.poll();
    assert_eq!(dev.port(1).unwrap().published_name(), "dup");
    assert_ne!(
        dev.port(2).unwrap().published_name(),
        "dup",
        "port 2 became active with duplicate name 'dup'"
    );
}
