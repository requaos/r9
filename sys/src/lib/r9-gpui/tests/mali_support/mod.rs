#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use r9_draw::{Color, Rectangle};
use r9_gpui::mali::pipeline::{
    MALI_JOB_HEADER_WORDS, MALI_JOB_MAGIC, MALI_JOB_VERSION, MALI_OP_DRAW_SOLID,
    MALI_OP_DRAW_TEXTURED, MALI_OP_END, MALI_OP_SET_BLEND, MALI_OP_SET_PIPELINE,
    MALI_OP_SET_SCISSOR, MaliJob,
};
use r9_gpui::scene::{
    MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow, Underline,
};
use r9_gpui::{MaliBo, MaliDevice, MaliDeviceInfo, MaliStats, MaliSubmit, PresenterError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MockMaliEvent {
    WriteBo(u32),
    Submit(u64),
    WaitFence(u64),
    DisplayReleaseWait(u64),
    Flip(u32, u64),
    FreeBo(u32),
}

#[derive(Default)]
pub struct MockMaliState {
    pub next_id: u32,
    pub mem: HashMap<u32, Vec<u8>>,
    pub sizes: HashMap<u32, u32>,
    pub allocs: Vec<(u32, u32)>,
    pub frees: Vec<u32>,
    pub submits: Vec<MaliSubmit>,
    pub flips: Vec<(u32, u64)>,
    pub waited: Vec<u64>,
    pub display_release_waits: Vec<u64>,
    pub events: Vec<MockMaliEvent>,
    pub next_fence: u64,
    pub fail_info: bool,
    pub fail_alloc_all: bool,
    pub fail_alloc_at_least: Option<u32>,
    pub fail_submit: bool,
    pub fail_wait: bool,
    pub fail_display_release: bool,
    pub fail_flip: bool,
    pub fail_write_all: bool,
    pub fail_stats: bool,
    pub reset_calls: u32,
    pub drain_calls: u32,
    pub record_writes: bool,
    pub writes: Vec<(u32, u32, Vec<u8>)>,
    pub stats: MaliStats,
}

pub struct MockMaliDevice {
    pub state: Rc<RefCell<MockMaliState>>,
    pub info: MaliDeviceInfo,
}

impl MockMaliDevice {
    pub fn new() -> (Self, Rc<RefCell<MockMaliState>>) {
        let state = Rc::new(RefCell::new(MockMaliState::default()));
        let info = MaliDeviceInfo { width: 1280, height: 720, pitch: 5120, refresh_hz: 60 };
        (Self { state: Rc::clone(&state), info }, state)
    }
}

impl MaliDevice for MockMaliDevice {
    fn info(&mut self) -> Result<MaliDeviceInfo, PresenterError> {
        if self.state.borrow().fail_info {
            return Err(PresenterError::Io(std::io::Error::other("mock info failure")));
        }
        Ok(self.info)
    }

    fn alloc_bo(&mut self, size: u32, align: u32) -> Result<MaliBo, PresenterError> {
        let mut state = self.state.borrow_mut();
        state.allocs.push((size, align));
        if state.fail_alloc_all || state.fail_alloc_at_least.is_some_and(|min| size >= min) {
            return Err(PresenterError::Io(std::io::Error::other("mock alloc failure")));
        }
        state.next_id += 1;
        let id = state.next_id;
        state.mem.insert(id, vec![0u8; size as usize]);
        state.sizes.insert(id, size);
        Ok(MaliBo { id, size })
    }

    fn free_bo(&mut self, bo: &MaliBo) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        if state.mem.remove(&bo.id).is_none() {
            return Err(PresenterError::Io(std::io::Error::other("mock: free unknown BO")));
        }
        state.sizes.remove(&bo.id);
        state.frees.push(bo.id);
        state.events.push(MockMaliEvent::FreeBo(bo.id));
        Ok(())
    }

    fn write_bo(&mut self, bo: &MaliBo, offset: u32, data: &[u8]) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        if state.fail_write_all {
            return Err(PresenterError::Io(std::io::Error::other("mock write failure")));
        }
        if state.record_writes {
            state.writes.push((bo.id, offset, data.to_vec()));
        }
        let mem = state
            .mem
            .get_mut(&bo.id)
            .ok_or_else(|| PresenterError::Io(std::io::Error::other("missing BO")))?;
        let start = offset as usize;
        let end = start + data.len();
        if end > mem.len() {
            return Err(PresenterError::Io(std::io::Error::other("BO write out of range")));
        }
        mem[start..end].copy_from_slice(data);
        state.events.push(MockMaliEvent::WriteBo(bo.id));
        Ok(())
    }

    fn read_bo(&mut self, bo: &MaliBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError> {
        let state = self.state.borrow();
        let mem = state
            .mem
            .get(&bo.id)
            .ok_or_else(|| PresenterError::Io(std::io::Error::other("missing BO")))?;
        let start = offset as usize;
        let end = start + out.len();
        if end > mem.len() {
            return Err(PresenterError::Io(std::io::Error::other("BO read out of range")));
        }
        out.copy_from_slice(&mem[start..end]);
        Ok(())
    }

    fn submit(&mut self, submit: &MaliSubmit) -> Result<u64, PresenterError> {
        let mut state = self.state.borrow_mut();
        if state.fail_submit {
            return Err(PresenterError::Io(std::io::Error::other("mock submit failure")));
        }
        if submit.job.words.is_empty() {
            return Err(PresenterError::Io(std::io::Error::other("empty job")));
        }
        if !state.mem.contains_key(&submit.target.id) {
            return Err(PresenterError::Io(std::io::Error::other("unknown target BO")));
        }
        for bo in &submit.write_bos {
            if !state.mem.contains_key(&bo.id) {
                return Err(PresenterError::Io(std::io::Error::other("unknown submitted BO")));
            }
        }
        state.next_fence += 1;
        let fence = state.next_fence;
        state.submits.push(submit.clone());
        state.events.push(MockMaliEvent::Submit(fence));
        Ok(fence)
    }

    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        if state.fail_wait {
            return Err(PresenterError::Io(std::io::Error::other("mock wait failure")));
        }
        state.waited.push(fence);
        state.events.push(MockMaliEvent::WaitFence(fence));
        Ok(())
    }

    fn wait_display_release(&mut self, fence: u64) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        state.display_release_waits.push(fence);
        state.events.push(MockMaliEvent::DisplayReleaseWait(fence));
        if state.fail_display_release {
            return Err(PresenterError::Io(std::io::Error::other(
                "mali: display release fences unavailable",
            )));
        }
        Ok(())
    }

    fn flip(&mut self, slot: u32, fence: u64) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        if state.fail_flip {
            return Err(PresenterError::Io(std::io::Error::other("mock flip failure")));
        }
        state.flips.push((slot, fence));
        state.events.push(MockMaliEvent::Flip(slot, fence));
        Ok(())
    }

    fn stats(&mut self) -> Result<MaliStats, PresenterError> {
        let state = self.state.borrow();
        if state.fail_stats {
            return Err(PresenterError::Io(std::io::Error::other("mock stats failure")));
        }
        Ok(state.stats)
    }

    fn reset(&mut self) -> Result<(), PresenterError> {
        self.state.borrow_mut().reset_calls += 1;
        Ok(())
    }

    fn drain(&mut self) -> Result<(), PresenterError> {
        self.state.borrow_mut().drain_calls += 1;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobHeader {
    pub magic: u32,
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub background: u32,
    pub pipeline_table: u32,
    pub mono_atlas: u32,
    pub poly_atlas: u32,
    pub target: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobCmd {
    SetPipeline(u32),
    SetScissor(u32, u32, u32, u32),
    SetBlend(bool, u32, u32, u32, u32),
    DrawSolid {
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        color: u32,
        radii: [u32; 4],
        flags: u32,
    },
    DrawTextured {
        kind: u32,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        tile: [u32; 4],
        tint: u32,
        flags: u32,
    },
    End,
}

pub fn decode_job(job: &MaliJob) -> (JobHeader, Vec<JobCmd>) {
    let words = &job.words;
    assert!(words.len() > MALI_JOB_HEADER_WORDS, "short job: {words:?}");
    let header = JobHeader {
        magic: words[0],
        version: words[1],
        width: words[2],
        height: words[3],
        background: words[4],
        pipeline_table: words[5],
        mono_atlas: words[6],
        poly_atlas: words[7],
        target: words[8],
    };
    assert_eq!(header.magic, MALI_JOB_MAGIC);
    assert_eq!(header.version, MALI_JOB_VERSION);
    assert_eq!(words[9], 0, "reserved header word");
    let mut cmds = Vec::new();
    let mut i = MALI_JOB_HEADER_WORDS;
    while i < words.len() {
        let op = words[i];
        match op {
            MALI_OP_END => {
                assert_eq!(i + 1, words.len(), "words after END");
                cmds.push(JobCmd::End);
                i += 1;
            }
            MALI_OP_SET_PIPELINE => {
                assert!(i + 2 <= words.len());
                cmds.push(JobCmd::SetPipeline(words[i + 1]));
                i += 2;
            }
            MALI_OP_SET_SCISSOR => {
                assert!(i + 5 <= words.len());
                cmds.push(JobCmd::SetScissor(
                    words[i + 1],
                    words[i + 2],
                    words[i + 3],
                    words[i + 4],
                ));
                i += 5;
            }
            MALI_OP_SET_BLEND => {
                assert!(i + 6 <= words.len());
                cmds.push(JobCmd::SetBlend(
                    words[i + 1] != 0,
                    words[i + 2],
                    words[i + 3],
                    words[i + 4],
                    words[i + 5],
                ));
                i += 6;
            }
            MALI_OP_DRAW_SOLID => {
                assert!(i + 11 <= words.len());
                cmds.push(JobCmd::DrawSolid {
                    x: words[i + 1],
                    y: words[i + 2],
                    w: words[i + 3],
                    h: words[i + 4],
                    color: words[i + 5],
                    radii: [words[i + 6], words[i + 7], words[i + 8], words[i + 9]],
                    flags: words[i + 10],
                });
                i += 11;
            }
            MALI_OP_DRAW_TEXTURED => {
                assert!(i + 12 <= words.len());
                cmds.push(JobCmd::DrawTextured {
                    kind: words[i + 1],
                    x: words[i + 2],
                    y: words[i + 3],
                    w: words[i + 4],
                    h: words[i + 5],
                    tile: [words[i + 6], words[i + 7], words[i + 8], words[i + 9]],
                    tint: words[i + 10],
                    flags: words[i + 11],
                });
                i += 12;
            }
            other => panic!("unknown job opcode {other} at word {i}: {words:?}"),
        }
    }
    (header, cmds)
}

pub fn test_scene(mono: r9_gpui::AtlasTile, poly: r9_gpui::AtlasTile) -> Scene {
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 1280, 720));
    scene.background = Color(0x1010_20FF);
    scene.push(ScenePrimitive::Quad(
        Quad::new(Rectangle::from_coords(20, 20, 300, 160), Color::rgba(240, 240, 240, 220))
            .with_border(Color::RED, [2.0; 4])
            .with_radius([8.0; 4]),
    ));
    scene.push(ScenePrimitive::Quad(Quad::new(
        Rectangle::from_coords(40, 200, 200, 260),
        Color::ACCENT_BLUE,
    )));
    scene.push(ScenePrimitive::Shadow(Shadow::new(
        Rectangle::from_coords(320, 40, 500, 180),
        Color::rgba(0, 0, 0, 120),
        12.0,
    )));
    scene.push(ScenePrimitive::MonochromeSprite(MonochromeSprite::new(
        Rectangle::from_coords(60, 60, 92, 92),
        mono,
        Color::WHITE,
    )));
    scene.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(120, 60, 160, 100),
        poly,
    )));
    scene.push(ScenePrimitive::Underline(Underline::new(
        Rectangle::from_coords(60, 140, 280, 144),
        Color::GREEN,
        2.0,
    )));
    scene
}
