mod mali_support;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::rc::Rc;

use r9_draw::{Color, Rectangle};
use r9_gpui::atlas::{AtlasKind, GlyphKey};
use r9_gpui::mali::pipeline::{
    MALI_JOB_MAGIC, MALI_JOB_VERSION, MALI_OP_END, MaliJob, pack_color, pipeline_table_bytes,
};
use r9_gpui::scene::{MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow};
use r9_gpui::{
    MaliBo, MaliDevice, MaliNamespaceIo, MaliPresenter, MaliStats, MaliSubmit, NamespaceMaliDevice,
    Presentation, PresenterError, ScenePresenter, SwapchainSlotState,
};

use mali_support::{JobCmd, decode_job};

const MODE_640: &str = "mode 640x480@60\n";
const CTL_BOUND: &str = "ctx 1 blobs 0 last 0 completed 0 bound 1\n";

#[derive(Default)]
struct NsState {
    mode: String,
    ctl: String,
    fail_mode_read: bool,
    fail_ctl_read: bool,
    blob_cmds: Vec<String>,
    blobs: BTreeMap<u32, Vec<u8>>,
    blob_replies: VecDeque<Vec<u8>>,
    pending_reply: Vec<u8>,
    override_next_alloc: Option<String>,
    override_next_read: Option<String>,
    fail_blob_write: bool,
    cmd_chunks: Vec<Vec<u8>>,
    pending_cmd: Vec<u8>,
    submits: Vec<Vec<u8>>,
    fence_cmds: Vec<String>,
    fence_completed: u64,
    fence_last: u64,
    fence_status_override: Option<String>,
    ctl_writes: Vec<String>,
    present_cmds: Vec<String>,
    presents: Vec<(u32, u64)>,
    release_cmds: Vec<String>,
    fail_release: bool,
    fail_present: bool,
    stats: String,
    stats_reads: u32,
}

#[derive(Clone)]
struct MockMaliIo {
    state: Rc<RefCell<NsState>>,
}

impl MockMaliIo {
    fn new(mode: &str, ctl: &str) -> (Self, Rc<RefCell<NsState>>) {
        let state = Rc::new(RefCell::new(NsState {
            mode: mode.to_owned(),
            ctl: ctl.to_owned(),
            ..NsState::default()
        }));
        (Self { state: Rc::clone(&state) }, state)
    }

    fn with_stats(mode: &str, ctl: &str, stats: &str) -> (Self, Rc<RefCell<NsState>>) {
        let (io, state) = Self::new(mode, ctl);
        state.borrow_mut().stats = stats.to_owned();
        (io, state)
    }
}

fn hex_decode(text: &str) -> io::Result<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return Err(io::Error::other("mock: odd hex length"));
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi =
            ((pair[0] as char).to_digit(16)).ok_or_else(|| io::Error::other("mock: bad hex"))?;
        let lo =
            ((pair[1] as char).to_digit(16)).ok_or_else(|| io::Error::other("mock: bad hex"))?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

impl MaliNamespaceIo for MockMaliIo {
    fn read_mode(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let state = self.state.borrow();
        if state.fail_mode_read {
            return Err(io::Error::new(io::ErrorKind::NotFound, "mock: no mode"));
        }
        let bytes = state.mode.as_bytes();
        let n = out.len().min(bytes.len());
        out[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn read_ctl(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let state = self.state.borrow();
        if state.fail_ctl_read {
            return Err(io::Error::new(io::ErrorKind::NotFound, "mock: no ctl"));
        }
        let bytes = state.ctl.as_bytes();
        let n = out.len().min(bytes.len());
        out[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn write_ctl(&mut self, data: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(data).map_err(io::Error::other)?;
        let mut state = self.state.borrow_mut();
        for line in text.lines() {
            state.ctl_writes.push(line.to_owned());
            match line.split_ascii_whitespace().next() {
                Some("drain") | Some("close") => {}
                _ => return Err(io::Error::other("mock: unknown ctl verb")),
            }
        }
        Ok(())
    }

    fn write_cmd(&mut self, data: &[u8]) -> io::Result<()> {
        let mut state = self.state.borrow_mut();
        if data.is_empty() || !data.len().is_multiple_of(4) {
            return Err(io::Error::other("mock: bad cmd alignment"));
        }
        if state.pending_cmd.len() + data.len() > 64 * 1024 {
            return Err(io::Error::other("mock: cmd buffer full"));
        }
        state.cmd_chunks.push(data.to_vec());
        state.pending_cmd.extend_from_slice(data);
        Ok(())
    }

    fn write_blob(&mut self, data: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(data).map_err(io::Error::other)?;
        let mut state = self.state.borrow_mut();
        if state.fail_blob_write {
            return Err(io::Error::other("mock: blob write failure"));
        }
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let verb = words.next().unwrap_or("");
            state.blob_cmds.push(line.to_owned());
            match verb {
                "alloc" => {
                    let slot: u32 = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad alloc"))?;
                    let size: u32 = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad alloc"))?;
                    if words.next().is_some() || slot == 0 || size == 0 {
                        return Err(io::Error::other("mock: bad alloc"));
                    }
                    if state.blobs.contains_key(&slot) {
                        return Err(io::Error::other("mock: slot in use"));
                    }
                    let aligned = size.div_ceil(4096) * 4096;
                    state.blobs.insert(slot, vec![0u8; aligned as usize]);
                    let reply = state
                        .override_next_alloc
                        .take()
                        .unwrap_or_else(|| format!("{slot} {aligned}\n"));
                    state.blob_replies.push_back(reply.into_bytes());
                }
                "free" => {
                    let slot: u32 = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad free"))?;
                    if words.next().is_some() || state.blobs.remove(&slot).is_none() {
                        return Err(io::Error::other("mock: free unknown blob"));
                    }
                }
                "write" => {
                    let slot: u32 = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad write"))?;
                    let offset: usize = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad write"))?;
                    let hex = words.next().ok_or_else(|| io::Error::other("mock: bad write"))?;
                    if words.next().is_some() {
                        return Err(io::Error::other("mock: bad write"));
                    }
                    let bytes = hex_decode(hex)?;
                    let blob = state
                        .blobs
                        .get_mut(&slot)
                        .ok_or_else(|| io::Error::other("mock: write unknown blob"))?;
                    let end = offset
                        .checked_add(bytes.len())
                        .ok_or_else(|| io::Error::other("mock: write overflow"))?;
                    if end > blob.len() {
                        return Err(io::Error::other("mock: write outside blob"));
                    }
                    blob[offset..end].copy_from_slice(&bytes);
                }
                "read" => {
                    let slot: u32 = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad read"))?;
                    let offset: usize = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad read"))?;
                    let len: usize = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad read"))?;
                    if words.next().is_some() || len == 0 || len > 64 * 1024 {
                        return Err(io::Error::other("mock: bad read"));
                    }
                    let default_reply = {
                        let blob = state
                            .blobs
                            .get(&slot)
                            .ok_or_else(|| io::Error::other("mock: read unknown blob"))?;
                        let end = offset
                            .checked_add(len)
                            .ok_or_else(|| io::Error::other("mock: read overflow"))?;
                        if end > blob.len() {
                            return Err(io::Error::other("mock: read outside blob"));
                        }
                        format!("{}\n", hex_encode(&blob[offset..end]))
                    };
                    let reply = state.override_next_read.take().unwrap_or(default_reply);
                    state.blob_replies.push_back(reply.into_bytes());
                }
                _ => return Err(io::Error::other("mock: unknown blob verb")),
            }
        }
        Ok(())
    }

    fn read_blob(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut state = self.state.borrow_mut();
        if state.pending_reply.is_empty() {
            let Some(reply) = state.blob_replies.pop_front() else {
                return Ok(0);
            };
            state.pending_reply = reply;
        }
        let n = out.len().min(state.pending_reply.len());
        out[..n].copy_from_slice(&state.pending_reply[..n]);
        state.pending_reply.drain(..n);
        Ok(n)
    }

    fn write_fence(&mut self, data: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(data).map_err(io::Error::other)?;
        let mut state = self.state.borrow_mut();
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let Some(verb) = words.next() else { continue };
            match verb {
                "emit" => {
                    if words.next().is_some() {
                        return Err(io::Error::other("mock: trailing emit"));
                    }
                    if state.pending_cmd.is_empty() {
                        return Err(io::Error::other("mock: no commands queued"));
                    }
                    let cmd = std::mem::take(&mut state.pending_cmd);
                    state.submits.push(cmd);
                    state.fence_last += 1;
                    state.fence_completed = state.fence_last;
                    state.fence_cmds.push("emit".to_owned());
                }
                "wait" => {
                    let target: u64 = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| io::Error::other("mock: bad wait"))?;
                    if words.next().is_some() || target == 0 || target > state.fence_last {
                        return Err(io::Error::other("mock: bad wait"));
                    }
                    state.fence_completed = state.fence_completed.max(target);
                    state.fence_cmds.push(format!("wait {target}"));
                }
                _ => return Err(io::Error::other("mock: unknown fence verb")),
            }
        }
        Ok(())
    }

    fn read_fence(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let state = self.state.borrow();
        let text = state
            .fence_status_override
            .clone()
            .unwrap_or_else(|| format!("{} {}\n", state.fence_completed, state.fence_last));
        let bytes = text.as_bytes();
        let n = out.len().min(bytes.len());
        out[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn read_stats(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut state = self.state.borrow_mut();
        state.stats_reads += 1;
        let bytes = state.stats.as_bytes();
        let n = out.len().min(bytes.len());
        out[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn write_release(&mut self, data: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(data).map_err(io::Error::other)?;
        let mut state = self.state.borrow_mut();
        if state.fail_release {
            return Err(io::Error::other("mock: display release failure"));
        }
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            if words.next() != Some("wait") {
                return Err(io::Error::other("mock: bad release"));
            }
            let _fence: u64 = words
                .next()
                .and_then(|w| w.parse().ok())
                .ok_or_else(|| io::Error::other("mock: bad release fence"))?;
            if words.next().is_some() {
                return Err(io::Error::other("mock: trailing release"));
            }
            state.release_cmds.push(line.to_owned());
        }
        Ok(())
    }

    fn write_present(&mut self, data: &[u8]) -> io::Result<()> {
        let text = std::str::from_utf8(data).map_err(io::Error::other)?;
        let mut state = self.state.borrow_mut();
        if state.fail_present {
            return Err(io::Error::other("mock: present failure"));
        }
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            if words.next() != Some("present") {
                return Err(io::Error::other("mock: bad present"));
            }
            let slot: u32 = words
                .next()
                .and_then(|w| w.parse().ok())
                .ok_or_else(|| io::Error::other("mock: bad present slot"))?;
            let fence: u64 = words
                .next()
                .and_then(|w| w.parse().ok())
                .ok_or_else(|| io::Error::other("mock: bad present fence"))?;
            if words.next().is_some() {
                return Err(io::Error::other("mock: trailing present"));
            }
            state.present_cmds.push(line.to_owned());
            state.presents.push((slot, fence));
        }
        Ok(())
    }
}

fn sample_job() -> MaliJob {
    MaliJob {
        words: vec![MALI_JOB_MAGIC, MALI_JOB_VERSION, 640, 480, 0, 0, 0, 0, 0, 0, MALI_OP_END],
        draw_calls: 0,
        primitives: 0,
    }
}

#[test]
fn namespace_mali_device_speaks_protocol_and_maps_blob_offsets() {
    let (io, state) = MockMaliIo::new(MODE_640, CTL_BOUND);
    let mut dev = NamespaceMaliDevice::with_io(io).expect("namespace device");
    let info = dev.info().expect("info");
    assert_eq!((info.width, info.height, info.pitch, info.refresh_hz), (640, 480, 2560, 60));

    let bo1 = dev.alloc_bo(4096, 64).expect("alloc 1");
    assert_eq!(bo1, MaliBo { id: 1, size: 4096 });
    let bo2 = dev.alloc_bo(100, 64).expect("alloc 2");
    assert_eq!(bo2, MaliBo { id: 2, size: 4096 }, "kernel aligns blob to 4096");
    {
        let st = state.borrow();
        assert_eq!(st.blob_cmds, vec!["alloc 1 4096", "alloc 2 100"]);
    }

    dev.write_bo(&bo1, 8, b"hello").expect("write");
    let mut out = [0u8; 5];
    dev.read_bo(&bo1, 8, &mut out).expect("read");
    assert_eq!(&out, b"hello");
    {
        let st = state.borrow();
        assert_eq!(st.blob_cmds[2], "write 1 8 68656c6c6f");
        assert_eq!(st.blob_cmds[3], "read 1 8 5");
        assert_eq!(&st.blobs[&1][8..13], b"hello");
    }

    let before = state.borrow().blob_cmds.len();
    assert!(dev.write_bo(&bo1, 4094, b"abc").is_err());
    assert!(dev.read_bo(&bo1, 4090, &mut [0u8; 7]).is_err());
    let unknown = MaliBo { id: 99, size: 64 };
    assert!(dev.write_bo(&unknown, 0, &[0]).is_err());
    assert!(dev.free_bo(&unknown).is_err());
    assert_eq!(state.borrow().blob_cmds.len(), before, "invalid ops send no protocol");

    let bo3 = dev.alloc_bo(6000, 64).expect("alloc 3");
    assert_eq!(bo3, MaliBo { id: 3, size: 8192 });
    let data: Vec<u8> = (0..5000).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
    dev.write_bo(&bo3, 16, &data).expect("large write");
    let mut back = vec![0u8; data.len()];
    dev.read_bo(&bo3, 16, &mut back).expect("large read");
    assert_eq!(back, data);

    // Chunking: 2048 bytes per protocol line.
    let big = vec![0x5Au8; 5000];
    let before = state.borrow().blob_cmds.len();
    dev.write_bo(&bo3, 0, &big).expect("chunked write");
    {
        let st = state.borrow();
        let lines: Vec<&String> = st.blob_cmds[before..].iter().collect();
        assert_eq!(lines.len(), 3);
        let mut offsets = Vec::new();
        let mut lens = Vec::new();
        for line in lines {
            let mut words = line.split_ascii_whitespace();
            assert_eq!(words.next(), Some("write"));
            assert_eq!(words.next(), Some("3"));
            offsets.push(words.next().unwrap().parse::<usize>().unwrap());
            let hex = words.next().unwrap();
            lens.push(hex.len() / 2);
        }
        assert_eq!(offsets, vec![0, 2048, 4096]);
        assert_eq!(lens, vec![2048, 2048, 904]);
        assert_eq!(&st.blobs[&3][..5000], &big[..]);
    }

    let before = state.borrow().blob_cmds.len();
    let mut read_big = vec![0u8; 5000];
    dev.read_bo(&bo3, 0, &mut read_big).expect("chunked read");
    assert_eq!(read_big, big);
    {
        let st = state.borrow();
        let lines: Vec<&String> = st.blob_cmds[before..].iter().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "read 3 0 2048");
        assert_eq!(lines[1], "read 3 2048 2048");
        assert_eq!(lines[2], "read 3 4096 904");
    }

    dev.free_bo(&bo2).expect("free 2");
    assert_eq!(state.borrow().blob_cmds.last().unwrap(), "free 2");
    assert!(!state.borrow().blobs.contains_key(&2));
    let without_bo2 = state.borrow().blob_cmds.len();
    assert!(dev.free_bo(&bo2).is_err());
    assert_eq!(state.borrow().blob_cmds.len(), without_bo2);

    drop(dev);
    let st = state.borrow();
    assert!(st.blobs.is_empty(), "drop frees remaining context blobs");
}

#[test]
fn namespace_mali_device_submits_waits_presents_and_reads_stats() {
    let stats = "submitted 9 completed 8 failed 1 resets 2 faults 3 drains 4\n";
    let (io, state) = MockMaliIo::with_stats(MODE_640, CTL_BOUND, stats);
    let mut dev = NamespaceMaliDevice::with_io(io).expect("device");
    let target = dev.alloc_bo(4096, 64).expect("target");
    let job = sample_job();
    let fence = dev
        .submit(&MaliSubmit { job: job.clone(), write_bos: vec![target], target })
        .expect("submit");
    assert_eq!(fence, 1);
    let fence2 = dev
        .submit(&MaliSubmit { job: job.clone(), write_bos: Vec::new(), target })
        .expect("submit 2");
    assert_eq!(fence2, 2);
    dev.wait_fence(fence).expect("wait 1");
    dev.wait_fence(0).expect("wait zero is a no-op");
    dev.wait_fence(fence2).expect("wait 2");
    dev.wait_display_release(fence2).expect("release wait");
    dev.flip(target.id, fence2).expect("present");
    {
        let st = state.borrow();
        assert_eq!(st.submits.len(), 2);
        let expected: Vec<u8> = job.words.iter().flat_map(|word| word.to_le_bytes()).collect();
        assert_eq!(st.submits[0], expected);
        assert_eq!(st.submits[1], expected);
        assert_eq!(st.pending_cmd.len(), 0);
        assert_eq!(st.fence_cmds, vec!["emit", "emit", "wait 1", "wait 2"]);
        assert_eq!(st.present_cmds, vec!["present 1 2"]);
        assert_eq!(st.presents, vec![(1, 2)]);
        assert_eq!(st.release_cmds, vec!["wait 2"]);
        assert_eq!(st.cmd_chunks.len(), 2);
        assert_eq!(st.cmd_chunks[0].len(), expected.len());
    }

    let parsed = dev.stats().expect("stats");
    assert_eq!(
        parsed,
        MaliStats { submitted: 9, completed: 8, failed: 1, resets: 2, faults: 3, drains: 4 }
    );
    state.borrow_mut().stats = stats.replace("submitted 9", "submitted 10");
    assert_eq!(dev.stats().expect("fresh stats").submitted, 10);
    assert_eq!(state.borrow().stats_reads, 2);
    dev.drain().expect("drain");
    assert_eq!(state.borrow().ctl_writes, vec!["drain"]);

    let before = state.borrow().cmd_chunks.len();
    let unknown = MaliBo { id: 77, size: 4096 };
    assert!(
        dev.submit(&MaliSubmit { job: job.clone(), write_bos: vec![unknown], target }).is_err()
    );
    assert!(
        dev.submit(&MaliSubmit { job: job.clone(), write_bos: Vec::new(), target: unknown })
            .is_err()
    );
    assert!(
        dev.submit(&MaliSubmit {
            job: MaliJob { words: Vec::new(), draw_calls: 0, primitives: 0 },
            write_bos: Vec::new(),
            target,
        })
        .is_err()
    );
    let mut oversized = vec![0u32; 16385];
    oversized[0] = MALI_JOB_MAGIC;
    assert!(
        dev.submit(&MaliSubmit {
            job: MaliJob { words: oversized, draw_calls: 0, primitives: 0 },
            write_bos: Vec::new(),
            target,
        })
        .is_err()
    );
    assert_eq!(state.borrow().cmd_chunks.len(), before, "failed submits write no cmd");

    let fence_cmds_before = state.borrow().fence_cmds.len();
    assert!(dev.wait_fence(99).is_err(), "wait past last fence fails");
    assert_eq!(state.borrow().fence_cmds.len(), fence_cmds_before);

    state.borrow_mut().fail_present = true;
    assert!(dev.flip(target.id, 1).is_err());
    state.borrow_mut().fail_present = false;

    // Malformed stats lines fail cleanly.
    for bad in [
        "submitted 1 completed 1\n",
        "submitted 1 completed 1 failed 0 resets 0 faults 0 drains nope\n",
        "submitted 1 completed 1 failed 0 resets 0 faults 0 drains 0 submitted 2\n",
        "submitted 1 completed 1 failed 0 resets 0 faults 0 drains 0 extra 1\n",
        "",
    ] {
        let (io, _) = MockMaliIo::with_stats(MODE_640, CTL_BOUND, bad);
        let mut dev = NamespaceMaliDevice::with_io(io).expect("device");
        assert!(dev.stats().is_err(), "should reject {bad:?}");
    }
}

#[test]
fn namespace_mali_device_rejects_bad_protocol_and_unavailable_device() {
    // Unavailable display mode/ctl gives NoGpu, malformed text gives Io.
    let (io, state) = MockMaliIo::new(MODE_640, CTL_BOUND);
    state.borrow_mut().fail_mode_read = true;
    assert!(matches!(NamespaceMaliDevice::with_io(io.clone()).err(), Some(PresenterError::NoGpu)));
    state.borrow_mut().fail_mode_read = false;
    state.borrow_mut().fail_ctl_read = true;
    assert!(matches!(NamespaceMaliDevice::with_io(io).err(), Some(PresenterError::NoGpu)));

    // Unpublished production MaliDisplayBackend leaves display/mode absent, so
    // the namespace factory stays explicitly fail-closed (NoGpu -> software).
    let (io, _) = MockMaliIo::new("", CTL_BOUND);
    assert!(matches!(NamespaceMaliDevice::with_io(io).err(), Some(PresenterError::NoGpu)));

    let (io, _) = MockMaliIo::new("mode 0x480@60\n", CTL_BOUND);
    assert!(matches!(NamespaceMaliDevice::with_io(io).err(), Some(PresenterError::Io(_))));
    let (io, _) = MockMaliIo::new("nonsense\n", CTL_BOUND);
    assert!(matches!(NamespaceMaliDevice::with_io(io).err(), Some(PresenterError::Io(_))));
    let (io, _) = MockMaliIo::new(MODE_640, "ctx 1 blobs 0 last 0 completed 0 bound 0\n");
    assert!(matches!(NamespaceMaliDevice::with_io(io).err(), Some(PresenterError::NoGpu)));
    let (io, _) = MockMaliIo::new(MODE_640, "garbage\n");
    assert!(matches!(NamespaceMaliDevice::with_io(io).err(), Some(PresenterError::Io(_))));

    // Bad alloc replies.
    for reply in ["2 4096\n", "1 0\n", "1 4096 extra\n", "1 nope\n"] {
        let (io, state) = MockMaliIo::new(MODE_640, CTL_BOUND);
        let mut dev = NamespaceMaliDevice::with_io(io).expect("device");
        state.borrow_mut().override_next_alloc = Some(reply.to_owned());
        assert!(dev.alloc_bo(4096, 64).is_err(), "bad alloc reply {reply:?}");
    }
    let (io, state) = MockMaliIo::new(MODE_640, CTL_BOUND);
    let mut dev = NamespaceMaliDevice::with_io(io).expect("device");
    state.borrow_mut().override_next_alloc = Some("1 2048\n".to_owned());
    assert!(dev.alloc_bo(4096, 64).is_err(), "reply smaller than request");

    // Bad blob read replies.
    for reply in ["zz\n", "00\n", "000102030405060708090a0b0c0d0e0f10\n"] {
        let (io, state) = MockMaliIo::new(MODE_640, CTL_BOUND);
        let mut dev = NamespaceMaliDevice::with_io(io).expect("device");
        let bo = dev.alloc_bo(4096, 64).expect("alloc");
        state.borrow_mut().override_next_read = Some(reply.to_owned());
        assert!(dev.read_bo(&bo, 0, &mut [0u8; 4]).is_err(), "bad read reply {reply:?}");
    }

    // Bad fence status replies.
    for reply in ["1\n", "a b\n", "0 0\n", "5 2\n"] {
        let (io, state) = MockMaliIo::new(MODE_640, CTL_BOUND);
        let mut dev = NamespaceMaliDevice::with_io(io).expect("device");
        let target = dev.alloc_bo(4096, 64).expect("alloc");
        state.borrow_mut().fence_status_override = Some(reply.to_owned());
        let result = dev.submit(&MaliSubmit { job: sample_job(), write_bos: Vec::new(), target });
        assert!(result.is_err(), "bad fence status {reply:?}");
    }

    // Blob write failure propagates as Io.
    let (io, state) = MockMaliIo::new(MODE_640, CTL_BOUND);
    let mut dev = NamespaceMaliDevice::with_io(io).expect("device");
    let bo = dev.alloc_bo(4096, 64).expect("alloc");
    state.borrow_mut().fail_blob_write = true;
    assert!(matches!(dev.write_bo(&bo, 0, b"x").err(), Some(PresenterError::Io(_))));
}

#[test]
fn namespace_mali_device_drives_presenter_end_to_end() {
    let (io, state) =
        MockMaliIo::new("mode 1280x720@60\n", "ctx 1 blobs 0 last 0 completed 0 bound 1\n");
    let device = NamespaceMaliDevice::with_io(io).expect("device");
    let shared: Rc<RefCell<Box<dyn MaliDevice>>> =
        Rc::new(RefCell::new(Box::new(device) as Box<dyn MaliDevice>));
    let mut presenter =
        MaliPresenter::from_shared(Rc::clone(&shared), 1280, 720).expect("presenter");
    {
        let st = state.borrow();
        assert_eq!(st.blob_cmds[0], "alloc 1 4096");
        assert!(st.blob_cmds.contains(&"alloc 2 3686400".to_owned()));
        assert!(st.blob_cmds.contains(&"alloc 3 1048576".to_owned()));
        assert!(st.blob_cmds.contains(&"alloc 4 4194304".to_owned()));
        assert_eq!(&st.blobs[&1][..80], &pipeline_table_bytes()[..]);
    }

    let mono_pixels = [0x10u8, 0x20, 0x30, 0x40];
    let poly_pixels = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let mono = presenter
        .atlas_mut()
        .insert(GlyphKey::new(1, 65, 16, AtlasKind::Monochrome), 2, 2, &mono_pixels)
        .expect("mono");
    let poly = presenter
        .atlas_mut()
        .insert(GlyphKey::new(2, 66, 16, AtlasKind::Polychrome), 2, 2, &poly_pixels)
        .expect("poly");

    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color(0x1010_20FF);
    let mut quad =
        Quad::new(Rectangle::from_coords(20, 20, 100, 80), Color::rgba(200, 100, 50, 128));
    quad.clip = Rectangle::from_coords(30, 30, 90, 70);
    scene.push(ScenePrimitive::Quad(quad));
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(40, 40, 50, 50),
        mono,
        Color::WHITE,
    )));
    scene.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(60, 40, 80, 60),
        poly,
    )));
    let mut shadow =
        Shadow::new(Rectangle::from_coords(100, 100, 200, 180), Color::rgba(0, 0, 0, 100), 0.0);
    shadow.clip = Rectangle::from_coords(110, 110, 190, 170);
    scene.push(ScenePrimitive::Shadow(shadow));
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(600, 400, 800, 600),
        Color::WHITE,
    )));

    let frame0 = presenter.render(&scene).expect("frame 0");
    assert!(!frame0.software);
    assert!(frame0.uses_gpu());
    assert_eq!(frame0.fence, Some(1));
    assert_eq!(frame0.atlas_uploads, 2);
    assert_eq!(frame0.presentation, Presentation::MaliSlot { slot: 2, fence: 1 });
    {
        let st = state.borrow();
        assert_eq!(st.submits.len(), 1);
        let words: Vec<u32> = st.submits[0]
            .chunks_exact(4)
            .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
            .collect();
        let job = MaliJob { words, draw_calls: 0, primitives: 0 };
        let (header, cmds) = decode_job(&job);
        assert_eq!(header.width, 1280);
        assert_eq!(header.height, 720);
        assert_eq!(header.background, pack_color(scene.background));
        assert!(cmds.contains(&JobCmd::SetScissor(30, 30, 60, 40)));
        assert!(cmds.contains(&JobCmd::SetBlend(true, 2, 3, 1, 3)));
        assert!(cmds.contains(&JobCmd::DrawTextured {
            kind: 0,
            x: 40,
            y: 40,
            w: 10,
            h: 10,
            tile: [mono.rect.x, mono.rect.y, 2, 2],
            tint: pack_color(Color::WHITE),
            flags: 0,
        }));
        assert!(cmds.contains(&JobCmd::DrawTextured {
            kind: 1,
            x: 60,
            y: 40,
            w: 20,
            h: 20,
            tile: [poly.rect.x, poly.rect.y, 2, 2],
            tint: pack_color(Color::WHITE),
            flags: 0,
        }));
        assert_eq!(st.fence_cmds, vec!["emit", "wait 1"]);
        assert_eq!(st.presents, vec![(2, 1)]);
        for row in 0..2usize {
            let mono_off = (mono.rect.y as usize + row) * 1024 + mono.rect.x as usize;
            assert_eq!(&st.blobs[&3][mono_off..mono_off + 2], &mono_pixels[row * 2..(row + 1) * 2]);
            let poly_off = ((poly.rect.y as usize + row) * 1024 + poly.rect.x as usize) * 4;
            assert_eq!(&st.blobs[&4][poly_off..poly_off + 8], &poly_pixels[row * 8..(row + 1) * 8]);
        }
    }

    let blob_cmds_after_first = state.borrow().blob_cmds.len();
    // The release node lets a single-buffer presenter reclaim the presented
    // target after the display release wait before reusing it.
    let frame1 = presenter.render(&scene).expect("frame 1 with display release");
    assert_eq!(frame1.presentation, Presentation::MaliSlot { slot: 2, fence: 2 });
    {
        let st = state.borrow();
        assert_eq!(st.blob_cmds.len(), blob_cmds_after_first, "no steady-state blob traffic");
        assert_eq!(st.submits.len(), 2);
        assert_eq!(st.presents, vec![(2, 1), (2, 2)]);
        assert_eq!(st.release_cmds, vec!["wait 1"]);
        assert_eq!(st.fence_cmds, vec!["emit", "wait 1", "emit", "wait 2"]);
    }
    let ownership = presenter.target_ownership();
    assert_eq!(ownership.len(), 1);
    assert_eq!(ownership[0].state, SwapchainSlotState::Presented { fence: 2 });
    assert_eq!(ownership[0].display_fence, Some(2));
    assert_eq!(ownership[0].pending_fence, None);
    {
        let stats = presenter.stats();
        assert_eq!(stats.frames_rendered, 2);
        assert_eq!(stats.render_failures, 0);
        assert_eq!(stats.display_release_failures, 0);
        assert_eq!(stats.display_releases_waited, 1);
    }

    // Resize waits display release for the displayed target, then replaces it.
    presenter.resize(640, 480).expect("resize with display release");
    {
        let st = state.borrow();
        assert!(st.release_cmds.contains(&"wait 2".to_owned()));
        assert!(!st.blobs.contains_key(&2), "old displayed target BO is freed after release");
        assert!(
            st.blob_cmds.contains(&"alloc 5 1228800".to_owned()),
            "resized target BO is allocated at 640x480 RGBA: {:?}",
            st.blob_cmds
        );
    }
    assert_eq!(presenter.device_info().width, 1280, "device mode stays the panel mode");

    drop(presenter);
    drop(shared);
    let st = state.borrow();
    assert!(st.blobs.is_empty(), "device context release frees remaining blobs");
}

#[test]
fn mali_modules_avoid_other_backend_identifiers() {
    let sources = [
        ("mali/mod.rs", include_str!("../src/mali/mod.rs")),
        ("mali/pipeline.rs", include_str!("../src/mali/pipeline.rs")),
        ("mali/presenter.rs", include_str!("../src/mali/presenter.rs")),
        ("mali/namespace.rs", include_str!("../src/mali/namespace.rs")),
    ];
    let forbidden = ["v3d", "bcl", "rcl", "qpu", "venus", "virtio", "uif", "bcm"];
    for (name, source) in sources {
        let lower = source.to_ascii_lowercase();
        for token in forbidden {
            assert!(
                !lower.contains(token),
                "{name} must not reference {token:?} identifiers or packets"
            );
        }
    }
    let lib = include_str!("../src/lib.rs");
    assert!(lib.contains("pub mod v3d;"), "V3D module remains registered");
    assert!(lib.contains("pub mod gpu;"), "Venus module remains registered");
}
