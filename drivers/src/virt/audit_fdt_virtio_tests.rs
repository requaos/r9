//! Tier-2C audit tests for `port::fdt` and `crate::virtio`:
//! - `fdt::DeviceTree::new` / `header_totalsize` validate `totalsize >= FDT_HEADER_SIZE`
//!   and `off_dt_struct`/`size_dt_struct` + `off_dt_strings`/`size_dt_strings` bounds
//!   before slicing, and survive stray `FDT_END_NODE`, unterminated `FDT_BEGIN_NODE`,
//!   `u32::MAX` `FDT_PROP` lengths, and `u64`-overflowing `ranges` translations.
//! - `virtio::Caps::parse` rejects truncated PCI config spaces (`len <= PCI_OFF_CAP_LIST`)
//!   before reading status or capability-list offsets.
//! - `virtio::GpuQueue::new` rejects 65,535 / 65,536 request pages without `u16`
//!   overflow or wraparound, and `VirtioGpuBackend::bind_scanout` / `scanout_flush`
//!   validate `width * height * 4 <= dma.len()`.
//! - `virtio::ConsoleQueues::recv_control` re-posts RX slots when `used.len > out.len()`,
//!   and `VirtioConsoleBackend::read_port` buffers leftover RX bytes across small reads.
//! - `virtio::SoundPcmQueue::reap` checks `data_len + SOUND_PCM_STATUS_LEN` with
//!   `checked_add` instead of panicking near `u32::MAX`.

use core::cell::{Cell, RefCell};
use core::sync::atomic::Ordering;
use std::rc::Rc;

use port::devgpu::GpuBackend;
use port::devvirtioport::VirtioPortBackend;
use port::fdt::{DeviceTree, FDT_HEADER_SIZE, TranslatedReg};
use crate::virtio::{
    CONSOLE_PORT_BUF, Caps, ConsoleQueue, ConsoleQueues, Dir, GpuDma, GpuQueue, NoAperture, PciCfg,
    RingMem, SoundPcmQueue, SoundPcmSlot, VIRTIO_CONSOLE_CONTROL_RX, VIRTIO_CONSOLE_CONTROL_TX,
    VirtioConsoleBackend, VirtioGpuBackend,
};

fn build_dtb(struct_words: &[u32], strings: &[u8]) -> Vec<u8> {
    let rsvmap_off = FDT_HEADER_SIZE;
    let rsvmap_len = 16usize; // single zero entry
    let struct_off = rsvmap_off + rsvmap_len;
    let struct_len = struct_words.len() * 4;
    let strings_off = struct_off + struct_len;
    let strings_len = strings.len();
    let total = strings_off + strings_len;

    let mut out = vec![0u8; total];
    let mut put = |off: usize, val: u32| {
        out[off..off + 4].copy_from_slice(&val.to_be_bytes());
    };
    put(0, 0xd00d_feed);
    put(4, total as u32);
    put(8, struct_off as u32);
    put(12, strings_off as u32);
    put(16, rsvmap_off as u32);
    put(20, 17);
    put(24, 16);
    put(28, 0);
    put(32, strings_len as u32);
    put(36, struct_len as u32);

    for (idx, &w) in struct_words.iter().enumerate() {
        let at = struct_off + idx * 4;
        out[at..at + 4].copy_from_slice(&w.to_be_bytes());
    }
    out[strings_off..strings_off + strings_len].copy_from_slice(strings);
    out
}

#[test]
fn fdt_rejects_out_of_bounds_headers_and_survives_malformed_tokens_and_ranges() {
    // 1. Out-of-bounds `off_dt_struct + size_dt_struct > totalsize` must fail at `DeviceTree::new`,
    //    never panic later inside `structs()` / `strings()`!
    let mut bad_hdr = build_dtb(&[9], b"");
    let bad_off = (bad_hdr.len() as u32) - 4;
    bad_hdr[8..12].copy_from_slice(&bad_off.to_be_bytes());
    bad_hdr[36..40].copy_from_slice(&32u32.to_be_bytes());
    assert!(
        DeviceTree::new(&bad_hdr).is_err(),
        "DeviceTree::new accepted out-of-bounds struct block"
    );

    // 2. `header_totalsize` with `totalsize < FDT_HEADER_SIZE` must fail.
    let mut tiny_total = build_dtb(&[9], b"");
    tiny_total[4..8].copy_from_slice(&12u32.to_be_bytes());
    assert!(DeviceTree::header_totalsize(&tiny_total).is_err());

    // 3. Stray `FDT_END_NODE` (0x2) at depth 0 must NOT underflow `depth -= 1`!
    let stray_end = build_dtb(&[0x2, 0x9], b"");
    let dt_stray = DeviceTree::new(&stray_end).unwrap();
    assert!(dt_stray.root().is_none());
    assert_eq!(dt_stray.nodes().count(), 0);

    // 4. Unterminated `FDT_BEGIN_NODE` (no NUL byte) and `FDT_PROP` with `len = u32::MAX`
    //    must stop cleanly without panicking or arithmetic overflow.
    let unterm = build_dtb(&[0x1, 0x4141_4141, 0x4141_4141], b"");
    let dt_unterm = DeviceTree::new(&unterm).unwrap();
    assert!(dt_unterm.root().is_none());

    let huge_prop = build_dtb(&[0x1, 0x0, 0x3, u32::MAX, 0x0, 0x2, 0x9], b"reg\0");
    let dt_huge = DeviceTree::new(&huge_prop).unwrap();
    assert!(dt_huge.root().is_none());

    // 5. `ranges` entry whose `child_bus_addr + len` overflows `u64` must not panic in `Range::translate`!
    //    Strings table: "#address-cells\0#size-cells\0ranges\0reg\0"
    //    Offsets:       0               15          27      34
    let strings = b"#address-cells\0#size-cells\0ranges\0reg\0";
    let words = [
        // `/`
        0x1,
        0x0000_0000,
        0x3,
        4,
        0,
        2, // #address-cells = <2>
        0x3,
        4,
        15,
        2, // #size-cells = <2>
        // `/soc`
        0x1,
        u32::from_be_bytes(*b"soc\0"),
        0x3,
        4,
        0,
        2, // #address-cells = <2>
        0x3,
        4,
        15,
        2, // #size-cells = <2>
        // ranges = <child_hi child_lo parent_hi parent_lo len_hi len_lo> (24 bytes)
        // child_bus_addr = 0xFFFF_FFFF_FFFF_F000, len = 0x2000 -> overflows u64!
        0x3,
        24,
        27,
        0xFFFF_FFFF,
        0xFFFF_F000,
        0x0000_0000,
        0x1000_0000,
        0x0000_0000,
        0x0000_2000,
        // `/soc/dev`
        0x1,
        u32::from_be_bytes(*b"dev\0"),
        // reg = <0xFFFF_FFFF 0xFFFF_F100  0x0 0x100> (16 bytes)
        0x3,
        16,
        34,
        0xFFFF_FFFF,
        0xFFFF_F100,
        0x0000_0000,
        0x0000_0100,
        0x2, // end dev
        0x2, // end soc
        0x2, // end /
        0x9, // FDT_END
    ];
    let range_dtb = build_dtb(&words, strings);
    let dt_range = DeviceTree::new(&range_dtb).unwrap();
    let dev_node = dt_range.find_by_path("/soc/dev").unwrap();
    let translated: Vec<TranslatedReg> = dt_range.property_translated_reg_iter(dev_node).collect();
    assert_eq!(translated, vec![TranslatedReg::Unreachable]);
}

struct ShortPciCfg(Vec<u8>);

impl PciCfg for ShortPciCfg {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn read_u8(&self, off: usize) -> u8 {
        self.0[off]
    }
    fn read_u32(&self, off: usize) -> u32 {
        u32::from_le_bytes(self.0[off..off + 4].try_into().unwrap())
    }
}

#[test]
fn virtio_caps_parse_rejects_short_pci_cfg_without_oob_read() {
    let mut bytes = vec![0u8; 16];
    bytes[0x06] = 0x10; // PCI_STATUS_CAP_LIST set, but config space ends before 0x34!
    let cfg = ShortPciCfg(bytes);
    assert!(Caps::parse(&cfg).is_err());
}

#[derive(Clone)]
struct Mem(Rc<RefCell<Vec<u8>>>);

impl Mem {
    fn new(len: usize) -> Self {
        Self(Rc::new(RefCell::new(vec![0u8; len])))
    }
    fn set_u16(&self, off: usize, v: u16) {
        self.0.borrow_mut()[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn set_u32(&self, off: usize, v: u32) {
        self.0.borrow_mut()[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
}

impl RingMem for Mem {
    fn read_u16(&self, off: usize) -> u16 {
        u16::from_le_bytes(self.0.borrow()[off..off + 2].try_into().unwrap())
    }
    fn read_u32(&self, off: usize) -> u32 {
        u32::from_le_bytes(self.0.borrow()[off..off + 4].try_into().unwrap())
    }
    fn read_u64(&self, off: usize) -> u64 {
        u64::from_le_bytes(self.0.borrow()[off..off + 8].try_into().unwrap())
    }
    fn write_u16(&self, off: usize, v: u16) {
        self.set_u16(off, v);
    }
    fn write_u32(&self, off: usize, v: u32) {
        self.set_u32(off, v);
    }
    fn write_u64(&self, off: usize, v: u64) {
        self.0.borrow_mut()[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn fence(&self, _order: Ordering) {}
}

struct SmallDma {
    buf: RefCell<Vec<u8>>,
    entries: Vec<(u64, u32)>,
}

impl GpuDma for SmallDma {
    fn len(&self) -> usize {
        self.buf.borrow().len()
    }
    fn write_bytes(&self, offset: usize, bytes: &[u8]) {
        self.buf.borrow_mut()[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
    fn read_bytes(&self, offset: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.buf.borrow()[offset..offset + out.len()]);
    }
    fn entries(&self) -> &[(u64, u32)] {
        &self.entries
    }
}

#[test]
fn virtio_gpu_queue_rejects_65535_and_65536_pages_and_scanout_checks_dma_bounds() {
    let dummy_page = Mem::new(4096);
    for count in [65_535usize, 65_536usize] {
        let reqs: Vec<(Mem, u64)> = (0..count).map(|_| (dummy_page.clone(), 0x1000)).collect();
        let res = GpuQueue::new(
            Mem::new(16 * 256),
            Mem::new(6 + 2 * 256),
            Mem::new(6 + 8 * 256),
            reqs,
            Mem::new(4096),
            0x2000,
            4096,
            256,
        );
        assert!(res.is_err(), "GpuQueue::new accepted {count} request pages on a 256-entry ring");
    }

    // `VirtioGpuBackend::bind_scanout` / `scanout_flush` must reject scanout dimensions
    // exceeding `dma.len()` instead of panicking inside `GpuDma::write_bytes`!
    let q = GpuQueue::new(
        Mem::new(16 * 8),
        Mem::new(6 + 2 * 8),
        Mem::new(6 + 8 * 8),
        vec![(Mem::new(4096), 0x1000)],
        Mem::new(4096),
        0x2000,
        4096,
        8,
    )
    .unwrap();
    let dma = SmallDma { buf: RefCell::new(vec![0u8; 4096]), entries: vec![(0x3000, 4096)] };
    // 64 * 64 * 4 = 16,384 bytes > 4,096-byte DMA buffer!
    let mut gpu = VirtioGpuBackend::<_, _, NoAperture>::new(q, Mem::new(16), 0, 0, dma, 64, 64);
    let fb = port::devdraw::Framebuffer2D::new(64, 64, 0);
    assert!(gpu.bind_scanout().is_err());
    assert!(gpu.scanout_flush(&fb).is_err());
}

fn make_console_queue(
    index: u16,
    dir: Dir,
    qsize: u16,
    nbuf: usize,
    cap: u32,
) -> (ConsoleQueue<Mem>, Mem, Vec<Mem>, Cell<u16>) {
    let desc = Mem::new(16 * qsize as usize);
    let avail = Mem::new(6 + 2 * qsize as usize);
    let used = Mem::new(6 + 8 * qsize as usize);
    let bufs: Vec<Mem> = (0..nbuf).map(|_| Mem::new(cap as usize)).collect();
    let q = ConsoleQueue::new(
        desc,
        avail,
        used.clone(),
        index,
        0,
        dir,
        qsize,
        bufs.iter().cloned().map(|m| (m, 0x1000)).collect(),
        cap,
    )
    .unwrap();
    (q, used, bufs, Cell::new(0))
}

fn deliver_used(used: &Mem, bufs: &[Mem], qsize: u16, completed: &Cell<u16>, slot: usize, data: &[u8]) {
    bufs[slot].0.borrow_mut()[..data.len()].copy_from_slice(data);
    let at = completed.get() as usize;
    let e = 4 + (at % qsize as usize) * 8;
    used.set_u32(e, slot as u32);
    used.set_u32(e + 4, data.len() as u32);
    completed.set(completed.get().wrapping_add(1));
    used.set_u16(2, completed.get());
}

#[test]
fn virtio_console_re_posts_control_rx_on_short_buf_and_buffers_partial_port_rx() {
    let (crx, crx_used, crx_bufs, crx_done) =
        make_console_queue(VIRTIO_CONSOLE_CONTROL_RX, Dir::Rx, 8, 2, 64);
    let (ctx, _, _, _) = make_console_queue(VIRTIO_CONSOLE_CONTROL_TX, Dir::Tx, 8, 2, 64);
    let (prx, prx_used, prx_bufs, prx_done) =
        make_console_queue(0, Dir::Rx, 8, 2, CONSOLE_PORT_BUF);
    let (ptx, _, _, _) = make_console_queue(1, Dir::Tx, 8, 2, CONSOLE_PORT_BUF);

    let notify = Mem::new(16);
    let mut queues =
        ConsoleQueues::new(Some(crx), Some(ctx), vec![prx], vec![ptx], true, 80, 24).unwrap();
    queues.post_initial(&notify).unwrap();

    // 1. Two oversized control packets read into a tiny 4-byte buffer must NOT exhaust all 2 RX slots:
    //    slot 0 and slot 1 must be re-posted so a subsequent valid 8-byte message on slot 0 succeeds!
    deliver_used(&crx_used, &crx_bufs, 8, &crx_done, 0, &[0xAA; 16]);
    let mut tiny = [0u8; 4];
    assert!(queues.recv_control(&mut tiny, &notify).is_err());

    deliver_used(&crx_used, &crx_bufs, 8, &crx_done, 1, &[0xBB; 16]);
    assert!(queues.recv_control(&mut tiny, &notify).is_err());

    // Now host re-uses re-posted slot 0 for a normal 8-byte control packet:
    let valid_ctrl = [1, 0, 0, 0, 6, 0, 1, 0];
    deliver_used(&crx_used, &crx_bufs, 8, &crx_done, 0, &valid_ctrl);
    let mut normal = [0u8; 64];
    let got = queues.recv_control(&mut normal, &notify).unwrap().expect("slot 0 was leaked!");
    assert_eq!(&normal[..got], &valid_ctrl);

    // 2. `VirtioConsoleBackend::read_port` called with a small 16-byte buffer must NOT drop
    //    the remaining 84 bytes of a 100-byte host RX packet!
    let mut backend = VirtioConsoleBackend::new(queues, notify, 0);
    let expected: Vec<u8> = (0u8..100).collect();
    deliver_used(&prx_used, &prx_bufs, 8, &prx_done, 0, &expected);

    let mut reassembled = Vec::new();
    let mut small = [0u8; 16];
    loop {
        let n = backend.read_port(0, &mut small).unwrap();
        if n == 0 {
            break;
        }
        reassembled.extend_from_slice(&small[..n]);
    }
    assert_eq!(
        reassembled, expected,
        "VirtioConsoleBackend::read_port truncated/dropped bytes on small caller buffer"
    );
}

#[test]
fn virtio_sound_pcm_reap_handles_near_u32_max_data_len_without_overflow() {
    let desc = Mem::new(16 * 4);
    let avail = Mem::new(6 + 2 * 4);
    let used = Mem::new(6 + 8 * 4);
    let notify = Mem::new(16);
    let slot = SoundPcmSlot {
        xfer: Mem::new(16),
        xfer_pa: 0x1000,
        data: Mem::new(16),
        data_pa: 0x2000,
        data_cap: u32::MAX - 3,
        status: Mem::new(16),
        status_pa: 0x3000,
    };
    let mut q = SoundPcmQueue::new(desc, avail, used.clone(), 2, 0, Dir::Tx, 4, vec![slot]).unwrap();
    q.post(0, 0, u32::MAX - 3, &notify).unwrap();

    // Device reports `len = 12` (not 8), triggering `data_len + 8` comparison where `data_len = u32::MAX - 3`!
    used.set_u32(4, 0); // head id = 0
    used.set_u32(8, 12); // len = 12
    used.set_u16(2, 1); // used_idx = 1

    let res = q.reap().expect("used entry present");
    assert!(res.is_err());
}
