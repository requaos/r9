//! Positive host pins for the P0 Mali and NPU backend seams: publish-once
//! backends, owner-checked contexts, bounded resources, cross-context denial,
//! fence retirement and last-close cleanup ordering.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Once};

use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::devgpu::{
    self, MAX_MALI_BLOB_BYTES, MaliBackend, MaliDisplayBackend, MaliDisplayMode, MaliInfo,
    MaliPresent, MaliRect, MaliStats,
};
use port::devnpu::{
    self, MAX_NPU_MODEL_BYTES, MAX_NPU_TENSOR_BYTES, NpuBackend, NpuInfo, NpuJobRequest, NpuStats,
};

fn read_text(chan: &mut Chan) -> String {
    let mut buf = [0u8; 4096];
    let n = devgpu::read(chan, &mut buf, u64::MAX).expect("read") as usize;
    String::from_utf8(buf[..n].to_vec()).expect("utf8")
}

fn open_ctx_node(ctx: &Chan, name: &[u8], mode: u32) -> Chan {
    let node = devgpu::walk(ctx, name).expect("walk ctx node");
    devgpu::open(&node, mode).expect("open ctx node")
}

fn open_ctx(root: &Chan, ns: &[u8]) -> (u32, Chan, Chan) {
    let dir = devgpu::walk(root, ns).expect("walk ns");
    let clone = devgpu::walk(&dir, b"clone").expect("walk clone");
    let mut clone = devgpu::open(&clone, ORDWR).expect("open clone");
    let id: u32 = read_text(&mut clone).trim().parse().expect("ctx id");
    let ctx = devgpu::walk(&dir, id.to_string().as_bytes()).expect("walk ctx dir");
    (id, clone, ctx)
}

struct MaliState {
    events: Vec<String>,
    blobs: BTreeMap<(u32, u32), Vec<u8>>,
    submits: Vec<(u32, u64, Vec<u8>)>,
    completed: u64,
    stats: MaliStats,
    display_mode: MaliDisplayMode,
    edid: Vec<u8>,
    presents: Vec<MaliPresent>,
    damages: Vec<MaliRect>,
    releases: Vec<u64>,
}

struct MockMali {
    state: Arc<Mutex<MaliState>>,
}

impl MaliBackend for MockMali {
    fn info(&mut self) -> port::Result<MaliInfo> {
        Ok(MaliInfo { gpu_id: 0xa867, cores: 4, csf_version: 2 })
    }

    fn stats(&mut self) -> MaliStats {
        self.state.lock().unwrap().stats
    }

    fn alloc_blob(&mut self, ctx_id: u32, slot: u32, size: u64) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.blobs.contains_key(&(ctx_id, slot)) {
            return Err("mock mali: slot in use");
        }
        st.blobs.insert((ctx_id, slot), vec![0u8; size as usize]);
        st.events.push(format!("alloc {ctx_id} {slot} {size}"));
        Ok(())
    }

    fn free_blob(&mut self, ctx_id: u32, slot: u32) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.blobs.remove(&(ctx_id, slot)).is_none() {
            return Err("mock mali: no such blob");
        }
        st.events.push(format!("free {ctx_id} {slot}"));
        Ok(())
    }

    fn write_blob(&mut self, ctx_id: u32, slot: u32, offset: u64, data: &[u8]) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        let blob = st.blobs.get_mut(&(ctx_id, slot)).ok_or("mock mali: no such blob")?;
        let start = offset as usize;
        let end = start.checked_add(data.len()).ok_or("mock mali: overflow")?;
        if end > blob.len() {
            return Err("mock mali: write out of range");
        }
        blob[start..end].copy_from_slice(data);
        Ok(())
    }

    fn read_blob(
        &mut self,
        ctx_id: u32,
        slot: u32,
        offset: u64,
        out: &mut [u8],
    ) -> port::Result<()> {
        let st = self.state.lock().unwrap();
        let blob = st.blobs.get(&(ctx_id, slot)).ok_or("mock mali: no such blob")?;
        let start = offset as usize;
        let end = start.checked_add(out.len()).ok_or("mock mali: overflow")?;
        if end > blob.len() {
            return Err("mock mali: read out of range");
        }
        out.copy_from_slice(&blob[start..end]);
        Ok(())
    }

    fn submit(&mut self, ctx_id: u32, fence: u64, cmd: &[u8]) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.submits.push((ctx_id, fence, cmd.to_vec()));
        st.events.push(format!("submit {ctx_id} {fence}"));
        Ok(())
    }

    fn fence_completed(&mut self, _ctx_id: u32, fence: u64) -> port::Result<bool> {
        Ok(self.state.lock().unwrap().completed >= fence)
    }

    fn wait_fence(&mut self, ctx_id: u32, fence: u64) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.completed = st.completed.max(fence);
        st.events.push(format!("wait {ctx_id} {fence}"));
        Ok(())
    }

    fn drain_context(&mut self, ctx_id: u32) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.completed = st.completed.max(0);
        st.events.push(format!("drain {ctx_id}"));
        Ok(())
    }
}

struct MockMaliDisplay {
    state: Arc<Mutex<MaliState>>,
}

impl MaliDisplayBackend for MockMaliDisplay {
    fn mode(&mut self) -> port::Result<MaliDisplayMode> {
        Ok(self.state.lock().unwrap().display_mode)
    }

    fn edid(&mut self) -> port::Result<Vec<u8>> {
        Ok(self.state.lock().unwrap().edid.clone())
    }

    fn present(&mut self, request: &MaliPresent) -> port::Result<()> {
        self.state.lock().unwrap().presents.push(*request);
        Ok(())
    }

    fn damage(&mut self, rect: MaliRect) -> port::Result<()> {
        self.state.lock().unwrap().damages.push(rect);
        Ok(())
    }

    fn wait_release(&mut self, fence: u64) -> port::Result<()> {
        self.state.lock().unwrap().releases.push(fence);
        Ok(())
    }
}

struct NpuState {
    events: Vec<String>,
    models: BTreeMap<(u32, u32), Vec<u8>>,
    tensors: BTreeMap<(u32, u32), Vec<u8>>,
    jobs: Vec<(u32, NpuJobRequest, u64)>,
    fence: u64,
    completed: u64,
    stats: NpuStats,
}

struct MockNpu {
    state: Arc<Mutex<NpuState>>,
}

impl NpuBackend for MockNpu {
    fn info(&mut self) -> port::Result<NpuInfo> {
        Ok(NpuInfo {
            cores: 3,
            max_model_bytes: MAX_NPU_MODEL_BYTES,
            max_tensor_bytes: MAX_NPU_TENSOR_BYTES,
        })
    }

    fn stats(&mut self) -> NpuStats {
        self.state.lock().unwrap().stats
    }

    fn create_model(&mut self, ctx_id: u32, model_id: u32, size: u64) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.models.contains_key(&(ctx_id, model_id)) {
            return Err("mock npu: model exists");
        }
        st.models.insert((ctx_id, model_id), vec![0u8; size as usize]);
        st.events.push(format!("create_model {ctx_id} {model_id} {size}"));
        Ok(())
    }

    fn load_model(&mut self, ctx_id: u32, model_id: u32, data: &[u8]) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        let model = st.models.get_mut(&(ctx_id, model_id)).ok_or("mock npu: no model")?;
        if data.len() > model.len() {
            return Err("mock npu: model load too large");
        }
        model[..data.len()].copy_from_slice(data);
        st.events.push(format!("load_model {ctx_id} {model_id} {}", data.len()));
        Ok(())
    }

    fn unload_model(&mut self, ctx_id: u32, model_id: u32) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.models.remove(&(ctx_id, model_id)).is_none() {
            return Err("mock npu: no model");
        }
        st.events.push(format!("unload_model {ctx_id} {model_id}"));
        Ok(())
    }

    fn alloc_tensor(&mut self, ctx_id: u32, tensor_id: u32, bytes: u64) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.tensors.contains_key(&(ctx_id, tensor_id)) {
            return Err("mock npu: tensor exists");
        }
        st.tensors.insert((ctx_id, tensor_id), vec![0u8; bytes as usize]);
        st.events.push(format!("alloc_tensor {ctx_id} {tensor_id} {bytes}"));
        Ok(())
    }

    fn free_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.tensors.remove(&(ctx_id, tensor_id)).is_none() {
            return Err("mock npu: no tensor");
        }
        st.events.push(format!("free_tensor {ctx_id} {tensor_id}"));
        Ok(())
    }

    fn write_tensor(
        &mut self,
        ctx_id: u32,
        tensor_id: u32,
        offset: u64,
        data: &[u8],
    ) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        let tensor = st.tensors.get_mut(&(ctx_id, tensor_id)).ok_or("mock npu: no tensor")?;
        let start = offset as usize;
        let end = start.checked_add(data.len()).ok_or("mock npu: overflow")?;
        if end > tensor.len() {
            return Err("mock npu: write out of range");
        }
        tensor[start..end].copy_from_slice(data);
        Ok(())
    }

    fn read_tensor(
        &mut self,
        ctx_id: u32,
        tensor_id: u32,
        offset: u64,
        out: &mut [u8],
    ) -> port::Result<()> {
        let st = self.state.lock().unwrap();
        let tensor = st.tensors.get(&(ctx_id, tensor_id)).ok_or("mock npu: no tensor")?;
        let start = offset as usize;
        let end = start.checked_add(out.len()).ok_or("mock npu: overflow")?;
        if end > tensor.len() {
            return Err("mock npu: read out of range");
        }
        out.copy_from_slice(&tensor[start..end]);
        Ok(())
    }

    fn map_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> port::Result<()> {
        self.state.lock().unwrap().events.push(format!("map_tensor {ctx_id} {tensor_id}"));
        Ok(())
    }

    fn unmap_tensor(&mut self, ctx_id: u32, tensor_id: u32) -> port::Result<()> {
        self.state.lock().unwrap().events.push(format!("unmap_tensor {ctx_id} {tensor_id}"));
        Ok(())
    }

    fn submit(&mut self, ctx_id: u32, job: &NpuJobRequest) -> port::Result<u64> {
        let mut st = self.state.lock().unwrap();
        for tensor in &job.tensors {
            if !st.tensors.contains_key(&(ctx_id, *tensor)) {
                return Err("mock npu: foreign tensor");
            }
        }
        if !st.models.contains_key(&(ctx_id, job.model_id)) {
            return Err("mock npu: foreign model");
        }
        st.fence += 1;
        let fence = st.fence;
        st.jobs.push((ctx_id, job.clone(), fence));
        st.events.push(format!("submit {ctx_id} {} {fence}", job.job_id));
        Ok(fence)
    }

    fn fence_completed(&mut self, _ctx_id: u32, fence: u64) -> port::Result<bool> {
        Ok(self.state.lock().unwrap().completed >= fence)
    }

    fn wait_fence(&mut self, ctx_id: u32, fence: u64) -> port::Result<()> {
        let mut st = self.state.lock().unwrap();
        st.completed = st.completed.max(fence);
        st.events.push(format!("wait_fence {ctx_id} {fence}"));
        Ok(())
    }

    fn drain_context(&mut self, ctx_id: u32) -> port::Result<()> {
        self.state.lock().unwrap().events.push(format!("drain_context {ctx_id}"));
        Ok(())
    }
}

struct Published {
    mali: Arc<Mutex<MaliState>>,
    npu: Arc<Mutex<NpuState>>,
}

static TEST_LOCK: Mutex<()> = Mutex::new(());
static ONCE: Once = Once::new();
static PUBLISHED: Mutex<Option<Published>> = Mutex::new(None);

fn publish_all() -> (Arc<Mutex<MaliState>>, Arc<Mutex<NpuState>>) {
    ONCE.call_once(|| {
        let mali = Arc::new(Mutex::new(MaliState {
            events: Vec::new(),
            blobs: BTreeMap::new(),
            submits: Vec::new(),
            completed: 0,
            stats: MaliStats {
                submitted: 4,
                completed: 3,
                failed: 1,
                resets: 2,
                faults: 5,
                drains: 6,
            },
            display_mode: MaliDisplayMode { width: 1920, height: 1080, refresh_hz: 60 },
            edid: vec![0x00, 0xff, 0x10, 0x20],
            presents: Vec::new(),
            damages: Vec::new(),
            releases: Vec::new(),
        }));
        let npu = Arc::new(Mutex::new(NpuState {
            events: Vec::new(),
            models: BTreeMap::new(),
            tensors: BTreeMap::new(),
            jobs: Vec::new(),
            fence: 0,
            completed: 0,
            stats: NpuStats {
                jobs_submitted: 7,
                jobs_completed: 5,
                jobs_failed: 2,
                contexts_drained: 3,
                contexts_cancelled: 1,
            },
        }));
        devgpu::publish_mali(Box::new(MockMali { state: Arc::clone(&mali) }))
            .expect("publish mali");
        devgpu::publish_mali_display(Box::new(MockMaliDisplay { state: Arc::clone(&mali) }))
            .expect("publish mali display");
        devnpu::publish_npu(Box::new(MockNpu { state: Arc::clone(&npu) })).expect("publish npu");
        *PUBLISHED.lock().unwrap() =
            Some(Published { mali: Arc::clone(&mali), npu: Arc::clone(&npu) });
    });
    let guard = PUBLISHED.lock().unwrap();
    let published = guard.as_ref().expect("published");
    (Arc::clone(&published.mali), Arc::clone(&published.npu))
}

#[test]
fn backends_publish_once() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = publish_all();
    assert!(devgpu::mali_bound());
    assert!(devgpu::mali_display_bound());
    assert!(devnpu::npu_bound());
    let state = Arc::new(Mutex::new(MaliState {
        events: Vec::new(),
        blobs: BTreeMap::new(),
        submits: Vec::new(),
        completed: 0,
        stats: MaliStats::default(),
        display_mode: MaliDisplayMode { width: 1, height: 1, refresh_hz: 1 },
        edid: Vec::new(),
        presents: Vec::new(),
        damages: Vec::new(),
        releases: Vec::new(),
    }));
    assert_eq!(
        devgpu::publish_mali(Box::new(MockMali { state: Arc::clone(&state) })).unwrap_err(),
        "devgpu: Mali backend published twice"
    );
    assert_eq!(
        devgpu::publish_mali_display(Box::new(MockMaliDisplay { state })).unwrap_err(),
        "devgpu: Mali display backend published twice"
    );
    let npu = Arc::new(Mutex::new(NpuState {
        events: Vec::new(),
        models: BTreeMap::new(),
        tensors: BTreeMap::new(),
        jobs: Vec::new(),
        fence: 0,
        completed: 0,
        stats: NpuStats::default(),
    }));
    assert_eq!(
        devnpu::publish_npu(Box::new(MockNpu { state: npu })).unwrap_err(),
        "devnpu: NPU backend published twice"
    );
}

#[test]
fn mali_context_blob_cmd_fence_display_and_close() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mali_state, _) = publish_all();
    let root = devgpu::attach().expect("#G attach");
    let (id, clone, ctx) = open_ctx(&root, b"mali");

    let mut stats = open_ctx_node(&ctx, b"stats", OREAD);
    assert_eq!(
        read_text(&mut stats),
        "submitted 4 completed 3 failed 1 resets 2 faults 5 drains 6\n"
    );

    let mut ctl = open_ctx_node(&ctx, b"ctl", ORDWR);
    assert!(read_text(&mut ctl).contains("bound 1"));

    let mut blob = open_ctx_node(&ctx, b"blob", ORDWR);
    devgpu_write(&mut blob, b"alloc 3 4096\n");
    assert_eq!(read_text(&mut blob), "3 4096\n");
    devgpu::write(&mut blob, b"alloc 4 0\n", 0).unwrap_err();
    devgpu::write(&mut blob, format!("alloc 4 {}\n", MAX_MALI_BLOB_BYTES + 1).as_bytes(), 0)
        .unwrap_err();
    devgpu::write(&mut blob, b"alloc 3 4096\n", 0).unwrap_err();
    devgpu::write(&mut blob, b"write 3 0 deadbeef\n", 0).expect("blob write");
    devgpu::write(&mut blob, b"read 3 0 4\n", 0).expect("blob read");
    assert_eq!(read_text(&mut blob), "deadbeef\n");
    devgpu::write(&mut blob, b"write 3 4095 0000\n", 0).unwrap_err();

    // A second context cannot reach the first context's blob slot.
    let (id_b, clone_b, ctx_b) = open_ctx(&root, b"mali");
    let mut blob_b = open_ctx_node(&ctx_b, b"blob", ORDWR);
    assert_eq!(
        devgpu::write(&mut blob_b, b"read 3 0 4\n", 0).unwrap_err(),
        "devgpu: blob is not owned by this context"
    );
    assert_eq!(
        devgpu::write(&mut blob_b, b"free 3\n", 0).unwrap_err(),
        "devgpu: blob is not owned by this context"
    );
    devgpu::write(&mut blob_b, b"alloc 3 4096\n", 0).expect("alloc B");
    assert_eq!(read_text(&mut blob_b), "3 4096\n");
    devgpu::write(&mut blob_b, b"free 3\n", 0).expect("free B");

    let mut cmd = open_ctx_node(&ctx, b"cmd", OWRITE);
    devgpu::write(&mut cmd, &[0x11, 0, 0, 0], 0).expect("queue cmd");
    devgpu::write(&mut cmd, &[0x11, 0, 0], 0).unwrap_err();
    let mut fence = open_ctx_node(&ctx, b"fence", ORDWR);
    devgpu::write(&mut fence, b"emit\n", 0).expect("emit");
    let mut fence_text = [0u8; 32];
    let n = devgpu::read(&mut fence, &mut fence_text, 0).expect("fence status") as usize;
    assert_eq!(&fence_text[..n], b"0 1\n");
    devgpu::write(&mut fence, b"wait 1\n", 0).expect("wait");
    let n = devgpu::read(&mut fence, &mut fence_text, 0).expect("fence status") as usize;
    assert_eq!(&fence_text[..n], b"1 1\n");
    devgpu::write(&mut fence, b"wait 2\n", 0).unwrap_err();

    let mut mode = open_ctx_node(
        &devgpu::walk(&devgpu::walk(&root, b"mali").unwrap(), b"display").unwrap(),
        b"mode",
        OREAD,
    );
    assert_eq!(read_text(&mut mode), "mode 1920x1080@60\n");
    let mut edid = open_ctx_node(
        &devgpu::walk(&devgpu::walk(&root, b"mali").unwrap(), b"display").unwrap(),
        b"edid",
        OREAD,
    );
    assert_eq!(read_text(&mut edid), "00ff1020\n");
    let mut present = open_ctx_node(
        &devgpu::walk(&devgpu::walk(&root, b"mali").unwrap(), b"display").unwrap(),
        b"present",
        OWRITE,
    );
    devgpu::write(&mut present, b"present 2 1\n", 0).expect("present");
    devgpu::write(&mut present, b"present nope\n", 0).unwrap_err();
    let mut damage = open_ctx_node(
        &devgpu::walk(&devgpu::walk(&root, b"mali").unwrap(), b"display").unwrap(),
        b"damage",
        OWRITE,
    );
    devgpu::write(&mut damage, b"damage 1 2 30 40\n", 0).expect("damage");
    devgpu::write(&mut damage, b"damage 1 2 0 40\n", 0).unwrap_err();
    let mut release = open_ctx_node(
        &devgpu::walk(&devgpu::walk(&root, b"mali").unwrap(), b"display").unwrap(),
        b"release",
        OWRITE,
    );
    devgpu::write(&mut release, b"wait 1\n", 0).expect("release wait");
    devgpu::write(&mut release, b"wait nope\n", 0).unwrap_err();
    devgpu::write(&mut release, b"wait 0\n", 0).unwrap_err();

    {
        let st = mali_state.lock().unwrap();
        assert_eq!(st.submits.len(), 1);
        assert_eq!(st.submits[0].0, id);
        assert_eq!(st.submits[0].1, 1);
        assert_eq!(st.submits[0].2, vec![0x11, 0, 0, 0]);
        assert!(st.blobs.contains_key(&(id, 3)));
        assert_eq_display(&st);
    }

    // Close B completely and prove cleanup drained before removing state.
    let base = mali_state.lock().unwrap().events.len();
    devgpu::close(&clone_b);
    devgpu::close(&blob_b);
    {
        let events = &mali_state.lock().unwrap().events[base..];
        assert!(events.iter().any(|e| e == &format!("drain {id_b}")), "{events:?}");
    }

    // Close A: open refs must hold the context until the last close.
    devgpu::close(&clone);
    let mali_dir = devgpu::walk(&root, b"mali").unwrap();
    assert!(devgpu::walk(&mali_dir, id.to_string().as_bytes()).is_ok());
    devgpu::close(&ctl);
    devgpu::close(&stats);
    devgpu::close(&blob);
    devgpu::close(&cmd);
    devgpu::close(&fence);
    devgpu::close(&mode);
    devgpu::close(&edid);
    devgpu::close(&present);
    devgpu::close(&damage);
    devgpu::close(&release);
    assert!(devgpu::walk(&mali_dir, id.to_string().as_bytes()).is_err());
    let state = mali_state.lock().unwrap();
    assert!(state.blobs.keys().all(|(ctx, _)| *ctx != id));
    assert_eq!(state.events.iter().filter(|e| *e == &format!("drain {id}")).count(), 1);
    assert_eq!(state.presents, vec![MaliPresent { slot: 2, fence: 1 }]);
    assert_eq!(state.damages, vec![MaliRect { x: 1, y: 2, width: 30, height: 40 }]);
    assert_eq!(state.releases, vec![1]);
}

fn assert_eq_display(st: &MaliState) {
    assert_eq!(st.display_mode, MaliDisplayMode { width: 1920, height: 1080, refresh_hz: 60 });
    assert_eq!(st.edid, vec![0x00, 0xff, 0x10, 0x20]);
}

fn devgpu_write(chan: &mut Chan, bytes: &[u8]) {
    devgpu::write(chan, bytes, 0).expect("write");
}

#[test]
fn npu_models_tensors_jobs_fences_and_cross_context_denial() {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_, npu_state) = publish_all();
    let root = devgpu::attach().expect("#G attach");
    let (id_a, clone_a, ctx_a) = open_ctx(&root, b"npu");
    let (id_b, clone_b, ctx_b) = open_ctx(&root, b"npu");
    assert_ne!(id_a, id_b);

    let mut info = open_ctx_node(&ctx_a, b"info", OREAD);
    let info_text = read_text(&mut info);
    assert!(info_text.contains("compute-only"), "{info_text}");
    assert!(info_text.contains("cores 3"), "{info_text}");
    let mut stats = open_ctx_node(&ctx_a, b"stats", OREAD);
    assert_eq!(
        read_text(&mut stats),
        "jobs_submitted 7 jobs_completed 5 jobs_failed 2 contexts_drained 3 contexts_cancelled 1\n"
    );

    let mut model_a = open_ctx_node(&ctx_a, b"model", ORDWR);
    devgpu_write(&mut model_a, b"create 1 4096\n");
    devgpu::write(&mut model_a, b"create 2 0\n", 0).unwrap_err();
    devgpu::write(&mut model_a, format!("create 2 {}\n", MAX_NPU_MODEL_BYTES + 1).as_bytes(), 0)
        .unwrap_err();
    devgpu_write(&mut model_a, b"load 1 deadbeef\n");
    assert_eq!(read_text(&mut model_a), "model 1 4096 empty\n");
    devgpu::write(&mut model_a, b"load 9 00\n", 0).unwrap_err();

    let mut tensor_a = open_ctx_node(&ctx_a, b"tensor", ORDWR);
    devgpu_write(&mut tensor_a, b"alloc 7 16\n");
    devgpu::write(&mut tensor_a, format!("alloc 8 {}\n", MAX_NPU_TENSOR_BYTES + 1).as_bytes(), 0)
        .unwrap_err();
    devgpu::write(&mut tensor_a, b"alloc 7 16\n", 0).unwrap_err();
    devgpu_write(&mut tensor_a, b"write 7 4 01020304\n");
    devgpu_write(&mut tensor_a, b"read 7 4 4\n");
    assert_eq!(read_text(&mut tensor_a), "01020304\n");
    devgpu::write(&mut tensor_a, b"write 7 14 00000000\n", 0).unwrap_err();
    devgpu_write(&mut tensor_a, b"map 7\n");
    devgpu::write(&mut tensor_a, b"map 7\n", 0).unwrap_err();
    devgpu_write(&mut tensor_a, b"unmap 7\n");
    devgpu::write(&mut tensor_a, b"unmap 7\n", 0).unwrap_err();

    // Context B owns neither model 1 nor tensor 7.
    let mut tensor_b = open_ctx_node(&ctx_b, b"tensor", ORDWR);
    assert_eq!(
        devgpu::write(&mut tensor_b, b"read 7 0 4\n", 0).unwrap_err(),
        "devnpu: tensor is not owned by this context"
    );
    assert_eq!(
        devgpu::write(&mut tensor_b, b"write 7 0 00\n", 0).unwrap_err(),
        "devnpu: tensor is not owned by this context"
    );
    assert_eq!(
        devgpu::write(&mut tensor_b, b"free 7\n", 0).unwrap_err(),
        "devnpu: tensor is not owned by this context"
    );
    let mut model_b = open_ctx_node(&ctx_b, b"model", ORDWR);
    assert_eq!(
        devgpu::write(&mut model_b, b"load 1 00\n", 0).unwrap_err(),
        "devnpu: model is not owned by this context"
    );
    devgpu_write(&mut model_b, b"create 1 64\n");
    let mut submit_b = open_ctx_node(&ctx_b, b"submit", ORDWR);
    assert_eq!(
        devgpu::write(&mut submit_b, b"submit 1 7\n", 0).unwrap_err(),
        "devnpu: tensor is not owned by this context"
    );

    // A submits its own model and mapped tensor.
    let mut submit_a = open_ctx_node(&ctx_a, b"submit", ORDWR);
    devgpu::write(&mut submit_a, b"submit 99 7\n", 0).unwrap_err();
    devgpu::write(&mut submit_a, b"submit 1 99\n", 0).unwrap_err();
    assert_eq!(
        devgpu::write(&mut submit_a, b"submit 1 7\n", 0).unwrap_err(),
        "devnpu: tensor is not mapped"
    );
    devgpu_write(&mut tensor_a, b"map 7\n");
    devgpu_write(&mut submit_a, b"submit 1 7\n");
    assert_eq!(read_text(&mut submit_a), "1\n");
    let mut fence_a = open_ctx_node(&ctx_a, b"fence", ORDWR);
    let mut buf = [0u8; 32];
    let n = devgpu::read(&mut fence_a, &mut buf, 0).expect("fence status") as usize;
    assert_eq!(&buf[..n], b"0 1\n");
    devgpu_write(&mut fence_a, b"wait 1\n");
    let n = devgpu::read(&mut fence_a, &mut buf, 0).expect("fence status") as usize;
    assert_eq!(&buf[..n], b"1 1\n");
    devgpu::write(&mut fence_a, b"wait 2\n", 0).unwrap_err();

    {
        let st = npu_state.lock().unwrap();
        assert_eq!(st.jobs.len(), 1);
        assert_eq!(st.jobs[0].0, id_a);
        assert_eq!(st.jobs[0].1.job_id, 1);
        assert_eq!(st.jobs[0].1.model_id, 1);
        assert_eq!(st.jobs[0].1.tensors, vec![7]);
        assert_eq!(st.jobs[0].2, 1);
        assert_eq!(&st.tensors[&(id_a, 7)][4..8], &[1, 2, 3, 4]);
    }

    // Last close of A drains jobs before freeing tensors and unloading models.
    let base = npu_state.lock().unwrap().events.len();
    devgpu::close(&clone_a);
    devgpu::close(&model_a);
    devgpu::close(&tensor_a);
    devgpu::close(&submit_a);
    devgpu::close(&fence_a);
    devgpu::close(&info);
    devgpu::close(&stats);
    let events = npu_state.lock().unwrap().events[base..].to_vec();
    let pos = |needle: String| events.iter().position(|e| *e == needle);
    let drain = pos(format!("drain_context {id_a}")).expect("drain event");
    let unmap = pos(format!("unmap_tensor {id_a} 7")).expect("unmap event");
    let free = pos(format!("free_tensor {id_a} 7")).expect("free tensor event");
    let unload = pos(format!("unload_model {id_a} 1")).expect("unload model event");
    assert!(drain < unmap, "{events:?}");
    assert!(unmap < free, "{events:?}");
    assert!(free < unload, "{events:?}");

    let npu_dir = devgpu::walk(&root, b"npu").unwrap();
    assert!(devgpu::walk(&npu_dir, id_a.to_string().as_bytes()).is_err());
    devgpu::write(&mut model_b, b"create 2 64\n", 0).expect("B still owned");
    let _ = read_text(&mut model_b);
    devgpu::close(&clone_b);
    devgpu::close(&model_b);
    devgpu::close(&tensor_b);
    devgpu::close(&submit_b);
}

#[cfg(feature = "test-support")]
#[test]
fn contexts_enforce_caller_owner_isolation() {
    use port::devperm::testing::{caller, with};

    let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = publish_all();
    let alice = caller(b"alice", false, 100, 7);
    let bob = caller(b"bob", false, 101, 7);
    let root = devgpu::attach().expect("#G attach");
    for ns in [b"mali".as_slice(), b"npu".as_slice()] {
        let dir = devgpu::walk(&root, ns).expect("walk ns");
        let clone = devgpu::walk(&dir, b"clone").expect("walk clone");
        let mut opened = with(alice.clone(), || devgpu::open(&clone, ORDWR)).expect("open clone");
        let id: u32 = read_text(&mut opened).trim().parse().expect("id");
        let ctx = devgpu::walk(&dir, id.to_string().as_bytes()).expect("walk ctx");
        let ctl = devgpu::walk(&ctx, b"ctl").expect("walk ctl");
        assert_eq!(
            with(bob.clone(), || devgpu::open(&ctl, ORDWR)).err().expect("bob denied"),
            "permission denied"
        );
        assert_eq!(
            with(bob.clone(), || devgpu::open(&ctx, OREAD)).err().expect("bob denied"),
            "permission denied"
        );
        let own = with(alice.clone(), || devgpu::open(&ctl, ORDWR)).expect("owner ctl");
        devgpu::close(&own);
        devgpu::close(&opened);
        assert!(with(alice.clone(), || devgpu::open(&ctl, ORDWR)).is_err());
    }
}
