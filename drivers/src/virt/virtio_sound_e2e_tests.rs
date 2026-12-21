//! Host pins for the modern VirtIO-Sound transport and the `#A`/`#V`
//! namec dispatch:
//!
//! - `SoundPcmQueue`'s TX publication is the §2.7.13 Release sequence and
//!   its retire the §2.7.14 Acquire sequence;
//! - the control/PCM/event queues complete a full
//!   `SET_PARAMS`/`PREPARE`/`START` + playback + capture exchange;
//! - `VirtioSoundBackend` adapts those queues to `AudioDmaBackend` and
//!   `/dev/audiostat` still serves the 64-byte `"R9AUSTAT"` record;
//! - `namec` routes `#A` to `DEV_AUDIO` (16) and `#V` to `DEV_VM` (18).

use core::cell::{Cell, RefCell};
use core::sync::atomic::Ordering;
use std::rc::Rc;

use port::Result;
use port::dat::{DEV_AUDIO, DEV_VIRTIO_PORT, DEV_VM, ORDWR, OREAD, OWRITE};
use port::devaudio::{
    AudioDevice, AudioDmaBackend, DmaProgress, DmaWindow, MAGIC, RECORD_LEN,
};
use port::devvm::{MockHypervisor, NODE_CLONE, qid_node};
use crate::virtio::{
    self, Dir, RingMem, SoundControlQueue, SoundEventQueue, SoundPcmQueue, SoundPcmSlot,
    SoundQueues, VirtioSoundBackend, SOUND_CONTROL_BUF, SOUND_PCM_BUF,
    VIRTIO_SND_PCM_FMT_S16, VIRTIO_SND_PCM_RATE_48000, VIRTIO_SND_S_OK,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(&'static str, usize, u8),
    Write(&'static str, usize, u64, u8),
    Fence(Ordering),
}

type Log = Rc<RefCell<Vec<Op>>>;
type Hook = Rc<dyn Fn(u16)>;

const DESC_STRIDE: usize = 16;
const AVAIL_OFF_IDX: usize = 2;
const AVAIL_OFF_RING: usize = 4;
const USED_OFF_IDX: usize = 2;
const USED_OFF_RING: usize = 4;

#[derive(Clone)]
struct MockMem {
    id: &'static str,
    bytes: Rc<RefCell<Vec<u8>>>,
    log: Log,
    hook: Rc<RefCell<Option<Hook>>>,
}

impl MockMem {
    fn new(id: &'static str, len: usize, log: &Log) -> MockMem {
        MockMem {
            id,
            bytes: Rc::new(RefCell::new(vec![0u8; len])),
            log: log.clone(),
            hook: Rc::new(RefCell::new(None)),
        }
    }

    fn set_hook(&self, hook: Hook) {
        *self.hook.borrow_mut() = Some(hook);
    }

    fn poke_u16(&self, off: usize, v: u16) {
        self.bytes.borrow_mut()[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn poke_u32(&self, off: usize, v: u32) {
        self.bytes.borrow_mut()[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn poke_bytes(&self, off: usize, data: &[u8]) {
        self.bytes.borrow_mut()[off..off + data.len()].copy_from_slice(data);
    }

    fn peek_bytes(&self, off: usize, len: usize) -> Vec<u8> {
        self.bytes.borrow()[off..off + len].to_vec()
    }

    /// A timed-out wait polls `SOUND_POLL_SPINS` times; only the head of a
    /// log is ever asserted, so the tail is not kept.
    fn record(&self, op: Op) {
        let mut log = self.log.borrow_mut();
        if log.len() < LOG_CAP {
            log.push(op);
        }
    }
}

const LOG_CAP: usize = 1 << 16;

impl RingMem for MockMem {
    fn read_u16(&self, off: usize) -> u16 {
        self.record(Op::Read(self.id, off, 2));
        u16::from_le_bytes(self.bytes.borrow()[off..off + 2].try_into().expect("2"))
    }
    fn read_u32(&self, off: usize) -> u32 {
        self.record(Op::Read(self.id, off, 4));
        u32::from_le_bytes(self.bytes.borrow()[off..off + 4].try_into().expect("4"))
    }
    fn read_u64(&self, off: usize) -> u64 {
        self.record(Op::Read(self.id, off, 8));
        u64::from_le_bytes(self.bytes.borrow()[off..off + 8].try_into().expect("8"))
    }
    fn write_u16(&self, off: usize, v: u16) {
        self.record(Op::Write(self.id, off, u64::from(v), 2));
        self.poke_u16(off, v);
        if off == AVAIL_OFF_IDX
            && let Some(hook) = self.hook.borrow().as_ref()
        {
            hook(v);
        }
    }
    fn write_u32(&self, off: usize, v: u32) {
        self.record(Op::Write(self.id, off, u64::from(v), 4));
        self.poke_u32(off, v);
    }
    fn write_u64(&self, off: usize, v: u64) {
        self.record(Op::Write(self.id, off, v, 8));
        self.bytes.borrow_mut()[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn fence(&self, order: Ordering) {
        self.record(Op::Fence(order));
    }
}

fn assert_subsequence(log: &[Op], expected: &[Op]) {
    let mut rest = log.iter();
    for want in expected {
        assert!(
            rest.any(|got| got == want),
            "missing or out-of-order op: {want:?}\nlog: {log:#?}"
        );
    }
}

/// A host-side device model: when the driver publishes `avail.idx`, write
/// the matching used entry and (for PCM) the status record.
struct DeviceModel {
    used: MockMem,
    qsize: u16,
    completed: Rc<Cell<u16>>,
}

impl DeviceModel {
    fn complete(&self, head: u32, len: u32) {
        let at = self.completed.get() as usize;
        let pos = at % self.qsize as usize;
        let e = USED_OFF_RING + pos * 8;
        self.used.poke_u32(e, head);
        self.used.poke_u32(e + 4, len);
        self.completed.set(self.completed.get().wrapping_add(1));
        self.used.poke_u16(USED_OFF_IDX, self.completed.get());
    }
}

fn build_control_queue(log: &Log) -> SoundControlQueue<MockMem> {
    let qsize = 2u16;
    let desc = MockMem::new("ctl.desc", DESC_STRIDE * qsize as usize, log);
    let avail = MockMem::new("ctl.avail", 6 + 2 * qsize as usize, log);
    let used = MockMem::new("ctl.used", 6 + 8 * qsize as usize, log);
    let request = MockMem::new("ctl.request", SOUND_CONTROL_BUF as usize, log);
    let response = MockMem::new("ctl.response", SOUND_CONTROL_BUF as usize, log);
    let model = Rc::new(DeviceModel {
        used: used.clone(),
        qsize,
        completed: Rc::new(Cell::new(0)),
    });
    let hook_model = model.clone();
    let hook_request = request.clone();
    let hook_response = response.clone();
    avail.set_hook(Rc::new(move |_idx| {
        let code = u32::from_le_bytes(hook_request.peek_bytes(0, 4).try_into().expect("4"));
        let len = if code == virtio::VIRTIO_SND_R_PCM_INFO {
            hook_response.poke_u32(0, VIRTIO_SND_S_OK);
            let mut info = [0u8; 32];
            info[8..16].copy_from_slice(&(1u64 << VIRTIO_SND_PCM_FMT_S16).to_le_bytes());
            info[16..24].copy_from_slice(&(1u64 << VIRTIO_SND_PCM_RATE_48000).to_le_bytes());
            info[24] = virtio::VIRTIO_SND_D_OUTPUT;
            info[25] = 1;
            info[26] = 2;
            hook_response.poke_bytes(4, &info);
            4 + 32
        } else {
            hook_response.poke_u32(0, VIRTIO_SND_S_OK);
            4
        };
        hook_model.complete(0, len);
    }));
    SoundControlQueue::new(
        desc,
        avail,
        used,
        request,
        0x1000,
        SOUND_CONTROL_BUF,
        response,
        0x2000,
        SOUND_CONTROL_BUF,
        qsize,
    )
    .expect("control queue")
}

fn build_event_queue(log: &Log) -> SoundEventQueue<MockMem> {
    let qsize = 8u16;
    let desc = MockMem::new("evt.desc", DESC_STRIDE * qsize as usize, log);
    let avail = MockMem::new("evt.avail", 6 + 2 * qsize as usize, log);
    let used = MockMem::new("evt.used", 6 + 8 * qsize as usize, log);
    let model = Rc::new(DeviceModel {
        used: used.clone(),
        qsize,
        completed: Rc::new(Cell::new(0)),
    });
    let mut buffers = Vec::new();
    for slot in 0..4u32 {
        let buffer = MockMem::new("evt.buf", 8, log);
        let hook_model = model.clone();
        let hook_buffer = buffer.clone();
        avail.set_hook(Rc::new(move |idx| {
            let slot_now = (idx.wrapping_sub(1)) & (qsize - 1);
            if slot_now < 4 {
                let s = slot_now as u32;
                hook_buffer.poke_u32(0, virtio::VIRTIO_SND_EVT_PCM_PERIOD_ELAPSED);
                hook_buffer.poke_u32(4, s);
                hook_model.complete(s, 8);
            }
        }));
        let _ = slot;
        buffers.push((buffer, 0x4000));
    }
    SoundEventQueue::new(
        desc,
        avail,
        used,
        virtio::VIRTIO_SND_QUEUE_EVENT,
        0,
        qsize,
        buffers,
    )
    .expect("event queue")
}

fn build_pcm_queue(log: &Log, dir: Dir) -> SoundPcmQueue<MockMem> {
    let qsize = 8u16;
    let desc = MockMem::new("pcm.desc", DESC_STRIDE * qsize as usize, log);
    let avail = MockMem::new("pcm.avail", 6 + 2 * qsize as usize, log);
    let used = MockMem::new("pcm.used", 6 + 8 * qsize as usize, log);
    let xfer = MockMem::new("pcm.xfer", 4, log);
    let data = MockMem::new("pcm.data", SOUND_PCM_BUF as usize, log);
    let status = MockMem::new("pcm.status", 8, log);
    let model = Rc::new(DeviceModel {
        used: used.clone(),
        qsize,
        completed: Rc::new(Cell::new(0)),
    });
    let hook_model = model.clone();
    let hook_status = status.clone();
    let hook_data = data.clone();
    avail.set_hook(Rc::new(move |_idx| {
        hook_status.poke_u32(0, VIRTIO_SND_S_OK);
        hook_status.poke_u32(4, 0);
        match dir {
            Dir::Tx => hook_model.complete(0, 8),
            Dir::Rx => {
                hook_data.poke_bytes(0, &vec![0x33; SOUND_PCM_BUF as usize]);
                hook_model.complete(0, SOUND_PCM_BUF + 8);
            }
        }
    }));
    SoundPcmQueue::new(
        desc,
        avail,
        used,
        if dir == Dir::Tx { virtio::VIRTIO_SND_QUEUE_TX } else { virtio::VIRTIO_SND_QUEUE_RX },
        0,
        dir,
        qsize,
        vec![SoundPcmSlot {
            xfer,
            xfer_pa: 0x1000,
            data,
            data_pa: 0x2000,
            data_cap: SOUND_PCM_BUF,
            status,
            status_pa: 0x3000,
        }],
    )
    .expect("PCM queue")
}

fn build_queues(log: &Log) -> SoundQueues<MockMem> {
    let control = build_control_queue(log);
    let events = build_event_queue(log);
    let tx = build_pcm_queue(log, Dir::Tx);
    let rx = build_pcm_queue(log, Dir::Rx);
    let notify = MockMem::new("notify", 64, log);
    SoundQueues::new(control, events, tx, rx, notify, 0, 0, 1).expect("sound queues")
}

/// A tiny helper so the control hook can decode its request with the same
/// little-endian convention as the driver.
#[test]
fn device_ids_and_wire_codes_are_the_virtio_1_2_numbers() {
    assert_eq!(virtio::VIRTIO_SND_QUEUE_CONTROL, 0);
    assert_eq!(virtio::VIRTIO_SND_QUEUE_EVENT, 1);
    assert_eq!(virtio::VIRTIO_SND_QUEUE_TX, 2);
    assert_eq!(virtio::VIRTIO_SND_QUEUE_RX, 3);
    assert_eq!(virtio::VIRTIO_SND_R_PCM_INFO, 0x0100);
    assert_eq!(virtio::VIRTIO_SND_R_PCM_SET_PARAMS, 0x0101);
    assert_eq!(virtio::VIRTIO_SND_R_PCM_PREPARE, 0x0102);
    assert_eq!(virtio::VIRTIO_SND_R_PCM_RELEASE, 0x0103);
    assert_eq!(virtio::VIRTIO_SND_R_PCM_START, 0x0104);
    assert_eq!(virtio::VIRTIO_SND_R_PCM_STOP, 0x0105);
    assert_eq!(VIRTIO_SND_S_OK, 0x8000);
    assert_eq!(VIRTIO_SND_PCM_FMT_S16, 5);
    assert_eq!(VIRTIO_SND_PCM_RATE_48000, 7);
    assert_eq!(
        virtio::sound_format(port::devaudio::PcmFormat::default()).unwrap(),
        VIRTIO_SND_PCM_FMT_S16
    );
    assert_eq!(virtio::sound_rate(48_000).unwrap(), VIRTIO_SND_PCM_RATE_48000);
    let set = virtio::encode_sound_pcm_set_params(0, 4096, 1024, 0, 2, 5, 7);
    assert_eq!(set.len(), 24);
    assert_eq!(&set[0..4], &0x0101u32.to_le_bytes());
    assert_eq!(&set[20..23], &[2, 5, 7]);
    let query = virtio::encode_sound_query_info(0x0100, 0, 1, 32);
    assert_eq!(query.len(), 16);
    assert_eq!(&query[12..16], &32u32.to_le_bytes());
}

#[test]
fn pcm_tx_posts_with_release_and_reaps_with_acquire() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut queue = build_pcm_queue(&log, Dir::Tx);
    let notify = MockMem::new("notify", 16, &log);
    queue.post(0, 0, 16, &notify).expect("post");
    let posted = log.borrow().clone();
    assert_subsequence(
        &posted,
        &[
            Op::Write("pcm.xfer", 0, 0, 4),
            Op::Write("pcm.desc", 16 + 8, 16, 4),
            Op::Write("pcm.avail", AVAIL_OFF_RING, 0, 2),
            Op::Fence(Ordering::Release),
            Op::Write("pcm.avail", AVAIL_OFF_IDX, 1, 2),
            Op::Fence(Ordering::Release),
            Op::Read("pcm.used", 0, 2),
        ],
    );
    let done = queue.reap().expect("used entry").expect("status");
    assert_eq!(done.slot, 0);
    assert_eq!(done.status, VIRTIO_SND_S_OK);
    let reaped = log.borrow().clone();
    let acquire = reaped
        .iter()
        .rposition(|op| *op == Op::Fence(Ordering::Acquire))
        .expect("acquire fence");
    let idx_read = reaped
        .iter()
        .rposition(|op| *op == Op::Read("pcm.used", USED_OFF_IDX, 2))
        .expect("used idx read");
    assert!(acquire < idx_read, "the acquire fence precedes the used-idx read");
}

#[test]
fn control_queue_configures_and_plays_a_pcm_stream() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut queues = build_queues(&log);
    queues.post_initial().expect("event post");
    let info = queues.pcm_info(1).expect("PCM info");
    assert_eq!(info.stream_id, 0);
    assert_eq!(info.direction, virtio::VIRTIO_SND_D_OUTPUT);
    queues
        .configure(port::devaudio::PcmFormat::default())
        .expect("configure 48000/2/16");
    let pcm = vec![0u8; 160];
    assert_eq!(queues.play(&pcm).expect("play"), 160);
    // A write larger than one data page is chunked into periods.
    let long = vec![0u8; SOUND_PCM_BUF as usize * 2 + 64];
    assert_eq!(queues.play(&long).expect("long play"), long.len() as u32);
    let mut capture = vec![0u8; 160];
    assert_eq!(queues.capture(&mut capture).expect("capture"), 160);
    assert_eq!(&capture[..16], &[0x33; 16]);
}

#[test]
fn virtio_sound_backend_feeds_the_audio_ring_and_audiostat() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut queues = build_queues(&log);
    queues.post_initial().expect("event post");
    queues.configure(port::devaudio::PcmFormat::default()).expect("configure");
    let backend = VirtioSoundBackend::new(queues, || 1_732_261_234_567_890);
    let mut dev = AudioDevice::new(Box::new(backend));
    let mut audio = {
        let root = dev.attach();
        let file = dev.walk(&root, b"audio").expect("walk audio");
        dev.open(&file, OWRITE).expect("open audio")
    };
    let pcm = vec![0u8; 4 * 40];
    assert_eq!(dev.write(&mut audio, &pcm, 0).expect("write"), pcm.len() as u64);
    let progress = dev.pump().expect("pump");
    assert_eq!(progress.consumed_frames, 40);
    assert_eq!(progress.hw_time_ns, 1_732_261_234_567_890);
    let mut stat = {
        let root = dev.attach();
        let file = dev.walk(&root, b"audiostat").expect("walk audiostat");
        dev.open(&file, OREAD).expect("open audiostat")
    };
    let mut record = [0u8; RECORD_LEN];
    assert_eq!(dev.read(&mut stat, &mut record, 0).expect("read"), RECORD_LEN as u64);
    assert_eq!(&record[..8], &MAGIC);
    assert_eq!(&record[..8], b"R9AUSTAT");
    assert_eq!(u32::from_le_bytes(record[10..14].try_into().expect("4")), 48_000);
}

#[test]
fn namec_routes_audio_and_vm_to_their_device_indices() {
    assert_eq!(DEV_AUDIO, 16);
    assert_eq!(DEV_VIRTIO_PORT, 17, "the older #P keeps its index");
    assert_eq!(DEV_VM, 18);

    struct Silent;
    impl AudioDmaBackend for Silent {
        fn service(
            &mut self,
            _pcm: DmaWindow<'_>,
            _format: port::devaudio::PcmFormat,
        ) -> Result<DmaProgress> {
            Ok(DmaProgress::default())
        }
    }
    port::devaudio::publish_live(Box::new(Silent)).expect("audio publish");
    port::devvm::publish_live(Box::new(MockHypervisor::new())).expect("vm publish");

    let audio_root = port::devaudio::attach().expect("attach #A");
    assert_eq!(audio_root.dev, DEV_AUDIO);
    assert_eq!(audio_root.path, b"#A");
    let stat = port::namec::walk_one(&audio_root, b"audiostat").expect("#A/audiostat walk");
    let mut stat = port::namec::open_chan(&stat, OREAD).expect("#A/audiostat open");
    let mut record = [0u8; RECORD_LEN];
    assert_eq!(
        port::namec::dev_read(&mut stat, &mut record, 0).expect("#A read"),
        RECORD_LEN as u64
    );
    assert_eq!(&record[..8], &MAGIC);
    let mut sb = [0u8; 128];
    assert!(port::namec::stat_chan(&stat, &mut sb).expect("#A stat") > 0);
    port::namec::close_chan(&stat);

    let vm_root = port::devvm::attach().expect("attach #V");
    assert_eq!(vm_root.dev, DEV_VM);
    assert_eq!(vm_root.path, b"#V");
    let clone = port::namec::walk_one(&vm_root, b"clone").expect("#V/clone walk");
    assert_eq!(qid_node(clone.qid.path), NODE_CLONE);
    let mut clone = port::namec::open_chan(&clone, ORDWR).expect("#V/clone open");
    let mut id = [0u8; 32];
    let n = port::namec::dev_read(&mut clone, &mut id, 0).expect("#V clone read") as usize;
    let text = String::from_utf8_lossy(&id[..n]);
    assert_eq!(text.trim().parse::<u32>().expect("vm id"), 1);
    assert!(port::namec::stat_chan(&clone, &mut sb).expect("#V stat") > 0);
    port::namec::close_chan(&clone);
}

/// H26b: a slow control device.  A request whose code is `slow_code` is only
/// noted on publish; `complete_late` answers it.  The stream state is
/// modelled as far as qemu's virtio-snd refuses START on a started stream.
#[derive(Clone)]
struct SlowControl {
    request: MockMem,
    response: MockMem,
    model: Rc<DeviceModel>,
    slow_code: Rc<Cell<Option<u32>>>,
    late: Rc<RefCell<Vec<u32>>>,
    seen: Rc<RefCell<Vec<u32>>>,
    started: Rc<Cell<bool>>,
}

impl SlowControl {
    fn published(&self) {
        let code = u32::from_le_bytes(self.request.peek_bytes(0, 4).try_into().expect("4"));
        if self.slow_code.get() == Some(code) {
            self.late.borrow_mut().push(code);
        } else {
            self.answer(code);
        }
    }

    fn complete_late(&self) {
        let code = self.late.borrow_mut().pop().expect("no late request to answer");
        self.answer(code);
    }

    fn answer(&self, code: u32) {
        self.seen.borrow_mut().push(code);
        let mut len = 4;
        let status = match code {
            virtio::VIRTIO_SND_R_PCM_INFO => {
                let mut info = [0u8; 32];
                info[24] = virtio::VIRTIO_SND_D_OUTPUT;
                self.response.poke_bytes(4, &info);
                len += 32;
                VIRTIO_SND_S_OK
            }
            virtio::VIRTIO_SND_R_PCM_START | virtio::VIRTIO_SND_R_PCM_SET_PARAMS
                if self.started.get() =>
            {
                virtio::VIRTIO_SND_S_BAD_MSG
            }
            virtio::VIRTIO_SND_R_PCM_START => {
                self.started.set(true);
                VIRTIO_SND_S_OK
            }
            virtio::VIRTIO_SND_R_PCM_STOP => {
                self.started.set(false);
                VIRTIO_SND_S_OK
            }
            _ => VIRTIO_SND_S_OK,
        };
        self.response.poke_u32(0, status);
        self.model.complete(0, len);
    }
}

fn build_slow_control_queue(log: &Log) -> (SoundControlQueue<MockMem>, SlowControl) {
    let qsize = 2u16;
    let desc = MockMem::new("ctl.desc", DESC_STRIDE * qsize as usize, log);
    let avail = MockMem::new("ctl.avail", 6 + 2 * qsize as usize, log);
    let used = MockMem::new("ctl.used", 6 + 8 * qsize as usize, log);
    let request = MockMem::new("ctl.request", SOUND_CONTROL_BUF as usize, log);
    let response = MockMem::new("ctl.response", SOUND_CONTROL_BUF as usize, log);
    let device = SlowControl {
        request: request.clone(),
        response: response.clone(),
        model: Rc::new(DeviceModel { used: used.clone(), qsize, completed: Rc::new(Cell::new(0)) }),
        slow_code: Rc::new(Cell::new(None)),
        late: Rc::new(RefCell::new(Vec::new())),
        seen: Rc::new(RefCell::new(Vec::new())),
        started: Rc::new(Cell::new(false)),
    };
    let hook = device.clone();
    avail.set_hook(Rc::new(move |_idx| hook.published()));
    let queue = SoundControlQueue::new(
        desc,
        avail,
        used,
        request,
        0x1000,
        SOUND_CONTROL_BUF,
        response,
        0x2000,
        SOUND_CONTROL_BUF,
        qsize,
    )
    .expect("control queue");
    (queue, device)
}

fn build_queues_with(
    log: &Log,
    control: SoundControlQueue<MockMem>,
    tx: SoundPcmQueue<MockMem>,
) -> SoundQueues<MockMem> {
    let events = build_event_queue(log);
    let rx = build_pcm_queue(log, Dir::Rx);
    let notify = MockMem::new("notify", 64, log);
    SoundQueues::new(control, events, tx, rx, notify, 0, 0, 1).expect("sound queues")
}

/// H26b: a control reply that misses the poll budget must not wedge the
/// queue.  The late used entry is drained before the chain is reused.
#[test]
fn a_late_control_reply_is_drained_instead_of_wedging_the_queue() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (control, device) = build_slow_control_queue(&log);
    let mut queues = build_queues_with(&log, control, build_pcm_queue(&log, Dir::Tx));

    device.slow_code.set(Some(virtio::VIRTIO_SND_R_PCM_INFO));
    assert_eq!(queues.pcm_info(1).err(), Some("virtio-sound: control reply did not arrive"));
    // Still in flight: the chain belongs to the device, so nothing is posted.
    assert_eq!(
        queues.configure(port::devaudio::PcmFormat::default()).err(),
        Some("virtio-sound: an earlier control request is still in flight")
    );
    assert_eq!(device.late.borrow().len(), 1, "the chain was reposted while the device owned it");

    device.complete_late();
    device.slow_code.set(None);
    queues.configure(port::devaudio::PcmFormat::default()).expect("the control queue recovers");
    assert!(queues.configured());
    assert_eq!(
        *device.seen.borrow(),
        [
            virtio::VIRTIO_SND_R_PCM_INFO,
            virtio::VIRTIO_SND_R_PCM_SET_PARAMS,
            virtio::VIRTIO_SND_R_PCM_PREPARE,
            virtio::VIRTIO_SND_R_PCM_START,
        ]
    );
}

/// H26b: the boot configure's START reply comes late.  The first `#A`
/// write settles it and plays, without a second START (which the device
/// refuses on a started stream).
#[test]
fn a_boot_configure_that_timed_out_is_resumed_by_the_first_write() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (control, device) = build_slow_control_queue(&log);
    let mut queues = build_queues_with(&log, control, build_pcm_queue(&log, Dir::Tx));
    queues.post_initial().expect("event post");

    device.slow_code.set(Some(virtio::VIRTIO_SND_R_PCM_START));
    assert_eq!(
        queues.configure(port::devaudio::PcmFormat::default()).err(),
        Some("virtio-sound: control reply did not arrive")
    );
    device.complete_late();
    device.slow_code.set(None);

    let backend = VirtioSoundBackend::new(queues, || 1);
    let mut dev = AudioDevice::new(Box::new(backend));
    let mut audio = {
        let root = dev.attach();
        let file = dev.walk(&root, b"audio").expect("walk audio");
        dev.open(&file, OWRITE).expect("open audio")
    };
    let pcm = vec![0u8; 4 * 40];
    assert_eq!(dev.write(&mut audio, &pcm, 0).expect("write"), pcm.len() as u64);
    assert_eq!(dev.pump().expect("the write resumes the stream").consumed_frames, 40);
    assert_eq!(
        *device.seen.borrow(),
        [
            virtio::VIRTIO_SND_R_PCM_SET_PARAMS,
            virtio::VIRTIO_SND_R_PCM_PREPARE,
            virtio::VIRTIO_SND_R_PCM_START,
        ]
    );
}

/// A slow TX device with several slots: a publish is only noted while
/// `slow` is set; `complete_late` returns the oldest with `status`.
#[derive(Clone)]
struct SlowTx {
    avail: MockMem,
    model: Rc<DeviceModel>,
    statuses: Vec<MockMem>,
    slow: Rc<Cell<bool>>,
    late: Rc<RefCell<Vec<u32>>>,
}

impl SlowTx {
    fn published(&self, idx: u16) {
        let p = idx.wrapping_sub(1) & (self.model.qsize - 1);
        let head = u32::from(u16::from_le_bytes(
            self.avail.peek_bytes(AVAIL_OFF_RING + 2 * p as usize, 2).try_into().expect("2"),
        ));
        if self.slow.get() {
            self.late.borrow_mut().push(head);
        } else {
            self.retire(head, VIRTIO_SND_S_OK);
        }
    }

    fn complete_late(&self, status: u32) {
        let head = self.late.borrow_mut().remove(0);
        self.retire(head, status);
    }

    fn retire(&self, head: u32, status: u32) {
        let slot = &self.statuses[head as usize / 3];
        slot.poke_u32(0, status);
        slot.poke_u32(4, 0);
        self.model.complete(head, 8);
    }
}

fn build_slow_tx_queue(log: &Log) -> (SoundPcmQueue<MockMem>, SlowTx) {
    let qsize = 16u16;
    let desc = MockMem::new("pcm.desc", DESC_STRIDE * qsize as usize, log);
    let avail = MockMem::new("pcm.avail", 6 + 2 * qsize as usize, log);
    let used = MockMem::new("pcm.used", 6 + 8 * qsize as usize, log);
    let mut slots = Vec::new();
    let mut statuses = Vec::new();
    for slot in 0..4u64 {
        let status = MockMem::new("pcm.status", 8, log);
        statuses.push(status.clone());
        slots.push(SoundPcmSlot {
            xfer: MockMem::new("pcm.xfer", 4, log),
            xfer_pa: 0x1000 + slot * 0x3000,
            data: MockMem::new("pcm.data", SOUND_PCM_BUF as usize, log),
            data_pa: 0x2000 + slot * 0x3000,
            data_cap: SOUND_PCM_BUF,
            status,
            status_pa: 0x3000 + slot * 0x3000,
        });
    }
    let device = SlowTx {
        avail: avail.clone(),
        model: Rc::new(DeviceModel { used: used.clone(), qsize, completed: Rc::new(Cell::new(0)) }),
        statuses,
        slow: Rc::new(Cell::new(false)),
        late: Rc::new(RefCell::new(Vec::new())),
    };
    let hook = device.clone();
    avail.set_hook(Rc::new(move |idx| hook.published(idx)));
    let queue = SoundPcmQueue::new(
        desc,
        avail,
        used,
        virtio::VIRTIO_SND_QUEUE_TX,
        0,
        Dir::Tx,
        qsize,
        slots,
    )
    .expect("PCM queue");
    (queue, device)
}

/// H26b: late TX completions are retired before the next transfer and are
/// never taken for it (here they carry an error status the new write must
/// not inherit).
#[test]
fn a_late_tx_completion_is_not_taken_for_the_next_transfer() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (tx, device) = build_slow_tx_queue(&log);
    let mut queues = build_queues_with(&log, build_control_queue(&log), tx);
    queues.configure(port::devaudio::PcmFormat::default()).expect("configure");

    device.slow.set(true);
    let pcm = vec![0u8; 160];
    for _ in 0..2 {
        assert_eq!(queues.play(&pcm).err(), Some("virtio-sound: TX transfer did not complete"));
    }
    device.complete_late(virtio::VIRTIO_SND_S_IO_ERR);
    device.complete_late(virtio::VIRTIO_SND_S_IO_ERR);
    device.slow.set(false);
    assert_eq!(queues.play(&pcm).expect("the next transfer stands alone"), 160);
    assert!(!queues.tx_queue().is_outstanding(), "every late slot was retired");
}

std::thread_local! {
    static FAKE_NOW: Cell<u64> = const { Cell::new(0) };
    static FAKE_READS: Cell<u64> = const { Cell::new(0) };
}

/// A clock that advances 1 ms on every read.
fn fake_clock() -> Option<u64> {
    FAKE_READS.with(|reads| reads.set(reads.get() + 1));
    FAKE_NOW.with(|now| {
        let at = now.get();
        now.set(at + 1_000);
        Some(at)
    })
}

fn fake_clock_reads() -> u64 {
    FAKE_READS.with(|reads| reads.replace(0))
}

/// The control waits end at `SOUND_CONTROL_DEADLINE_US` of clock time; the
/// late reply is drained by the next call and the queue is not latched.
#[test]
fn a_control_reply_deadline_is_clock_time_and_the_late_reply_is_drained() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (control, device) = build_slow_control_queue(&log);
    let mut queues = build_queues_with(&log, control, build_pcm_queue(&log, Dir::Tx))
        .with_poll_clock(fake_clock);
    let reads_per_wait = virtio::SOUND_CONTROL_DEADLINE_US / 1_000 + 1;
    fake_clock_reads();

    device.slow_code.set(Some(virtio::VIRTIO_SND_R_PCM_PREPARE));
    assert_eq!(
        queues.configure(port::devaudio::PcmFormat::default()).err(),
        Some("virtio-sound: control reply did not arrive")
    );
    // SET_PARAMS answered at once (one start read each), PREPARE ran out.
    assert_eq!(fake_clock_reads(), 1 + reads_per_wait);
    assert_eq!(
        queues.configure(port::devaudio::PcmFormat::default()).err(),
        Some("virtio-sound: an earlier control request is still in flight")
    );
    assert_eq!(fake_clock_reads(), reads_per_wait);
    assert_eq!(device.late.borrow().len(), 1, "the chain was reposted while the device owned it");

    device.complete_late();
    device.slow_code.set(None);
    queues.configure(port::devaudio::PcmFormat::default()).expect("the control queue recovers");
    assert!(queues.configured());
    assert_eq!(
        *device.seen.borrow(),
        [
            virtio::VIRTIO_SND_R_PCM_SET_PARAMS,
            virtio::VIRTIO_SND_R_PCM_PREPARE,
            virtio::VIRTIO_SND_R_PCM_START,
        ]
    );
}

/// A PCM transfer waits `SOUND_PCM_DEADLINE_US` of clock time.
#[test]
fn a_pcm_transfer_deadline_is_clock_time() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (tx, device) = build_slow_tx_queue(&log);
    let mut queues =
        build_queues_with(&log, build_control_queue(&log), tx).with_poll_clock(fake_clock);
    queues.configure(port::devaudio::PcmFormat::default()).expect("configure");
    fake_clock_reads();

    device.slow.set(true);
    let pcm = vec![0u8; 160];
    assert_eq!(queues.play(&pcm).err(), Some("virtio-sound: TX transfer did not complete"));
    assert_eq!(fake_clock_reads(), virtio::SOUND_PCM_DEADLINE_US / 1_000 + 1);
    device.complete_late(VIRTIO_SND_S_OK);
    device.slow.set(false);
    assert_eq!(queues.play(&pcm).expect("the late slot is retired first"), 160);
    assert!(!queues.tx_queue().is_outstanding());
}
