use alloc::boxed::Box;
use alloc::vec::Vec;
use std::sync::{Arc, Mutex, Once};

use crate::attach::SharedId;
use crate::devgpu::{
    self, NativeV3dBackend, NativeV3dBo, NativeV3dInfo, NativeV3dSubmit,
};

struct MockState {
    bos: Vec<(u32, u32, Vec<u8>)>,
    next_slot: u32,
    fence: u64,
    completed: u64,
    submits: Vec<NativeV3dSubmit>,
    csd: Vec<[u32; 7]>,
    flips: Vec<bool>,
}

struct MockNative {
    state: Arc<Mutex<MockState>>,
}

impl NativeV3dBackend for MockNative {
    fn info(&mut self) -> crate::Result<NativeV3dInfo> {
        Ok(NativeV3dInfo {
            width: 640,
            height: 480,
            pitch: 2560,
            front_gpu_va: 0x2000_0000,
            back_gpu_va: Some(0x2012_c000),
        })
    }

    fn alloc_bo(&mut self, size: u32, _align: u32) -> crate::Result<NativeV3dBo> {
        let mut state = self.state.lock().unwrap();
        state.next_slot += 1;
        let slot = state.next_slot;
        let gpu_va = 0x1000_0000 + slot * 0x10000;
        state.bos.push((slot, gpu_va, alloc::vec![0u8; size as usize]));
        Ok(NativeV3dBo { slot, gpu_va, size })
    }

    fn free_bo(&mut self, slot: u32) -> crate::Result<()> {
        let mut state = self.state.lock().unwrap();
        if let Some(pos) = state.bos.iter().position(|(s, _, _)| *s == slot) {
            state.bos.remove(pos);
            Ok(())
        } else {
            Err("mock: no such BO")
        }
    }

    fn write_bo(&mut self, slot: u32, offset: u32, data: &[u8]) -> crate::Result<()> {
        let mut state = self.state.lock().unwrap();
        let (_, _, mem) =
            state.bos.iter_mut().find(|(s, _, _)| *s == slot).ok_or("mock: no such BO")?;
        let start = offset as usize;
        let end = start + data.len();
        if end > mem.len() {
            return Err("mock: BO write out of range");
        }
        mem[start..end].copy_from_slice(data);
        Ok(())
    }

    fn read_bo(&mut self, slot: u32, offset: u32, out: &mut [u8]) -> crate::Result<()> {
        let state = self.state.lock().unwrap();
        let (_, _, mem) = state.bos.iter().find(|(s, _, _)| *s == slot).ok_or("mock: no such BO")?;
        let start = offset as usize;
        let end = start + out.len();
        if end > mem.len() {
            return Err("mock: BO read out of range");
        }
        out.copy_from_slice(&mem[start..end]);
        Ok(())
    }

    fn sync_bo(&mut self, _slot: u32) -> crate::Result<()> {
        Ok(())
    }

    fn submit(&mut self, submit: &NativeV3dSubmit) -> crate::Result<u64> {
        let mut state = self.state.lock().unwrap();
        state.fence += 1;
        state.submits.push(*submit);
        Ok(state.fence)
    }

    fn submit_csd(&mut self, cfgs: [u32; 7]) -> crate::Result<u64> {
        let mut state = self.state.lock().unwrap();
        state.fence += 1;
        state.csd.push(cfgs);
        Ok(state.fence)
    }

    fn fence_completed(&mut self, fence: u64) -> crate::Result<bool> {
        Ok(self.state.lock().unwrap().completed >= fence)
    }

    fn wait_fence(&mut self, fence: u64) -> crate::Result<()> {
        let mut state = self.state.lock().unwrap();
        if fence > state.fence {
            return Err("mock: unknown fence");
        }
        state.completed = state.completed.max(fence);
        Ok(())
    }

    fn flip(&mut self, back: bool) -> crate::Result<()> {
        self.state.lock().unwrap().flips.push(back);
        Ok(())
    }

    fn bo_segment(&mut self, _slot: u32) -> Option<SharedId> {
        None
    }
}

static TEST_LOCK: Mutex<()> = Mutex::new(());
static STATE: Mutex<Option<Arc<Mutex<MockState>>>> = Mutex::new(None);
static ONCE: Once = Once::new();

fn publish() -> Arc<Mutex<MockState>> {
    ONCE.call_once(|| {
        let state = Arc::new(Mutex::new(MockState {
            bos: Vec::new(),
            next_slot: 0,
            fence: 0,
            completed: 0,
            submits: Vec::new(),
            csd: Vec::new(),
            flips: Vec::new(),
        }));
        *STATE.lock().unwrap() = Some(Arc::clone(&state));
        devgpu::publish_native_v3d(Box::new(MockNative { state })).expect("publish native");
    });
    Arc::clone(STATE.lock().unwrap().as_ref().unwrap())
}

fn read_text(chan: &mut crate::dat::Chan) -> alloc::string::String {
    let mut buf = [0u8; 256];
    let n = devgpu::read(chan, &mut buf, u64::MAX).expect("read") as usize;
    alloc::string::String::from(core::str::from_utf8(&buf[..n]).unwrap())
}

#[test]
fn native_v3d_namespace_alloc_write_submit_fence_flip() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let state = publish();
    let root = devgpu::attach().expect("#G attach");
    let v3d = devgpu::walk(&root, b"v3d").expect("walk v3d");
    let info = devgpu::walk(&v3d, b"info").expect("walk info");
    let mut info = devgpu::open(&info, crate::dat::OREAD).expect("open info");
    let text = read_text(&mut info);
    assert!(text.contains("v3d 4.2"), "{text}");
    assert!(text.contains("width 640"), "{text}");
    let ctl = devgpu::walk(&v3d, b"ctl").expect("walk ctl");
    let mut ctl = devgpu::open(&ctl, crate::dat::ORDWR).expect("open ctl");
    let fence = devgpu::walk(&v3d, b"fence").expect("walk fence");
    let mut fence = devgpu::open(&fence, crate::dat::ORDWR).expect("open fence");

    devgpu::write(&mut ctl, b"alloc 4096 64\n", 0).expect("alloc");
    let reply = read_text(&mut ctl);
    let mut words = reply.split_ascii_whitespace();
    let slot: u32 = words.next().unwrap().parse().unwrap();
    let gpu_va: u32 = words.next().unwrap().parse().unwrap();
    assert_eq!(words.next(), Some("4096"));
    assert_eq!(gpu_va, 0x1000_0000 + slot * 0x10000);

    let write = alloc::format!("write {slot} 0 deadbeef\n");
    devgpu::write(&mut ctl, write.as_bytes(), 0).expect("write bo");
    let read = alloc::format!("read {slot} 0 4\n");
    devgpu::write(&mut ctl, read.as_bytes(), 0).expect("read bo");
    assert_eq!(read_text(&mut ctl), "deadbeef\n");

    let submit = alloc::format!("submit-rcl {slot} 16 {gpu_va}\n");
    devgpu::write(&mut ctl, submit.as_bytes(), 0).expect("submit-rcl");
    let fence_id: u64 = read_text(&mut ctl).trim().parse().unwrap();
    let submit = alloc::format!("submit {slot} 16 {slot} 16 {gpu_va} 186732544 524288\n");
    devgpu::write(&mut ctl, submit.as_bytes(), 0).expect("submit");
    let fence_id2: u64 = read_text(&mut ctl).trim().parse().unwrap();
    assert_eq!(fence_id2, fence_id + 1);
    devgpu::write(&mut ctl, b"submit-csd 1 2 3 4 5 6 7\n", 0).expect("submit-csd");
    let fence_id3: u64 = read_text(&mut ctl).trim().parse().unwrap();
    assert_eq!(fence_id3, fence_id2 + 1);
    let fence_text = read_text(&mut fence);
    assert_eq!(fence_text, alloc::format!("0 {fence_id3}\n"));
    devgpu::write(&mut fence, b"wait\n", 0).expect("wait");
    assert_eq!(read_text(&mut fence), alloc::format!("{fence_id3} {fence_id3}\n"));
    devgpu::write(&mut ctl, b"flip 1\n", 0).expect("flip");
    let free = alloc::format!("free {slot}\n");
    devgpu::write(&mut ctl, free.as_bytes(), 0).expect("free");

    let state = state.lock().unwrap();
    assert_eq!(state.submits.len(), 2);
    assert!(state.submits[0].bcl.is_none());
    assert_eq!(state.submits[0].rcl, (slot, 16));
    assert_eq!(state.submits[0].target_gpu_va, gpu_va);
    assert_eq!(state.submits[1].bcl, Some((slot, 16)));
    assert_eq!(state.submits[1].tile_alloc_gpu_va, 186732544);
    assert_eq!(state.submits[1].tile_alloc_size, 524288);
    assert_eq!(state.csd, vec![[1, 2, 3, 4, 5, 6, 7]]);
    assert_eq!(state.flips, vec![true]);
    assert!(state.bos.is_empty());
}

#[test]
fn native_v3d_ctl_rejects_unknown_verbs_and_bad_hex() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    publish();
    let root = devgpu::attach().expect("#G attach");
    let v3d = devgpu::walk(&root, b"v3d").expect("walk v3d");
    let ctl = devgpu::walk(&v3d, b"ctl").expect("walk ctl");
    let mut ctl = devgpu::open(&ctl, crate::dat::ORDWR).expect("open ctl");
    assert!(devgpu::write(&mut ctl, b"bogus\n", 0).is_err());
    devgpu::write(&mut ctl, b"alloc 64 64\n", 0).expect("alloc");
    let reply = read_text(&mut ctl);
    let slot = reply.split_ascii_whitespace().next().unwrap().to_string();
    let bad = alloc::format!("write {slot} 0 g\n");
    assert!(devgpu::write(&mut ctl, bad.as_bytes(), 0).is_err());
    let free = alloc::format!("free {slot}\n");
    devgpu::write(&mut ctl, free.as_bytes(), 0).expect("free");
    let mut stat = [0u8; 128];
    let n = devgpu::stat(&ctl, &mut stat).expect("stat");
    assert!(n > 0);
}
