#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use r9_draw::Rectangle;
use r9_draw::display::DrawTransport;
use r9_gpui::{WindowRequest, WsysBackend, WsysHandle};
use r9_venus::{CloneSession, GpuTransport, Handle, Node, VenusError};

#[derive(Debug, Default)]
pub struct WsysState {
    pub next_id: u32,
    pub windows: BTreeMap<u32, Rectangle>,
    pub labels: BTreeMap<u32, String>,
    pub paths: Vec<PathBuf>,
    pub commands: Vec<(u32, String)>,
    pub snarf: String,
}

#[derive(Clone)]
pub struct MockWsys {
    pub state: Rc<RefCell<WsysState>>,
}

impl MockWsys {
    pub fn new() -> Self {
        Self { state: Rc::new(RefCell::new(WsysState { next_id: 1, ..WsysState::default() })) }
    }

    pub fn commands(&self) -> Vec<(u32, String)> {
        self.state.borrow().commands.clone()
    }

    pub fn last_command(&self) -> Option<String> {
        self.state.borrow().commands.last().map(|(_, command)| command.clone())
    }

    pub fn commands_to(&self, id: u32) -> Vec<String> {
        self.state
            .borrow()
            .commands
            .iter()
            .filter(|(window, _)| *window == id)
            .map(|(_, command)| command.clone())
            .collect()
    }

    pub fn has_command(&self, needle: &str) -> bool {
        self.state.borrow().commands.iter().any(|(_, command)| command.contains(needle))
    }

    pub fn snarf(&self) -> String {
        self.state.borrow().snarf.clone()
    }
}

impl WsysBackend for MockWsys {
    fn create_window(&self, request: &WindowRequest) -> io::Result<WsysHandle> {
        let mut state = self.state.borrow_mut();
        let id = state.next_id;
        state.next_id += 1;
        state.windows.insert(id, request.rect);
        state.labels.insert(id, request.label.clone());
        let path = PathBuf::from(format!("/dev/wsys/{id}/wctl"));
        state.paths.push(path.clone());
        state.commands.push((id, format!("label {}\n", request.label)));
        Ok(WsysHandle { id, rect: request.rect, wctl: path })
    }

    fn query_rect(&self, window_id: u32) -> io::Result<Rectangle> {
        self.state
            .borrow()
            .windows
            .get(&window_id)
            .copied()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no window"))
    }

    fn write_wctl(&self, window_id: u32, command: &str) -> io::Result<()> {
        let mut state = self.state.borrow_mut();
        state.paths.push(PathBuf::from(format!("/dev/wsys/{window_id}/wctl")));
        state.commands.push((window_id, command.to_owned()));
        Ok(())
    }

    fn close_window(&self, window_id: u32) {
        self.state.borrow_mut().windows.remove(&window_id);
    }

    fn read_snarf(&self) -> io::Result<String> {
        Ok(self.state.borrow().snarf.clone())
    }

    fn write_snarf(&self, text: &str) -> io::Result<()> {
        self.state.borrow_mut().snarf = text.to_owned();
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct MockDraw {
    pub bytes: Rc<RefCell<Vec<u8>>>,
}

impl MockDraw {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.bytes.borrow().clone()
    }
}

impl DrawTransport for MockDraw {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.bytes.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct MockNode {
    ctx: u32,
    node: Node,
}

#[derive(Default)]
pub struct GpuState {
    pub next_ctx: u32,
    pub next_handle: i32,
    pub next_res: u32,
    pub clone_handles: BTreeMap<Handle, u32>,
    pub nodes: BTreeMap<Handle, MockNode>,
    pub writes: BTreeMap<Handle, Vec<u8>>,
    pub replies: BTreeMap<Handle, VecDeque<Vec<u8>>>,
    pub fence_last: u64,
    pub fence_completed: u64,
    pub auto_complete: bool,
    pub blobs: BTreeMap<u32, (usize, u32)>,
    pub segments: BTreeMap<usize, Box<[u8]>>,
    /// Copies of detached host-mappable segments, in detach order, so tests
    /// can inspect staging bytes written before the mapping was torn down.
    pub detached_segments: Vec<Vec<u8>>,
    pub seg_calls: Vec<(Vec<u8>, Handle)>,
    pub fail_cmd: bool,
    pub fail_blob: bool,
}

impl GpuState {
    fn new() -> Self {
        Self { next_ctx: 1, next_handle: 1000, next_res: 1, auto_complete: true, ..Self::default() }
    }

    pub fn node_handle(&self, ctx: u32, node: Node) -> Option<Handle> {
        self.nodes
            .iter()
            .find(|(_, entry)| entry.ctx == ctx && entry.node == node)
            .map(|(handle, _)| *handle)
    }

    pub fn cmd_bytes(&self) -> Vec<u8> {
        self.node_handle(1, Node::Cmd)
            .and_then(|handle| self.writes.get(&handle).cloned())
            .unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct MockGpu {
    pub state: Rc<RefCell<GpuState>>,
}

impl MockGpu {
    pub fn new() -> Self {
        Self { state: Rc::new(RefCell::new(GpuState::new())) }
    }

    pub fn shared(&self) -> Rc<RefCell<GpuState>> {
        Rc::clone(&self.state)
    }
}

impl Default for MockGpu {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuTransport for MockGpu {
    fn open_clone(&mut self) -> Result<CloneSession, VenusError> {
        let mut state = self.state.borrow_mut();
        let ctx_id = state.next_ctx;
        state.next_ctx += 1;
        let handle = state.next_handle;
        state.next_handle += 1;
        state.clone_handles.insert(handle, ctx_id);
        Ok(CloneSession { ctx_id, handle })
    }

    fn open_node(&mut self, ctx_id: u32, node: Node) -> Result<Handle, VenusError> {
        let mut state = self.state.borrow_mut();
        let handle = state.next_handle;
        state.next_handle += 1;
        state.nodes.insert(handle, MockNode { ctx: ctx_id, node });
        Ok(handle)
    }

    fn read(&mut self, handle: Handle, buf: &mut [u8]) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        if let Some(ctx) = state.clone_handles.get(&handle).copied() {
            let text = format!("{ctx}\n");
            let n = text.len().min(buf.len());
            buf[..n].copy_from_slice(&text.as_bytes()[..n]);
            return Ok(n);
        }
        let Some(entry) = state.nodes.get(&handle).cloned() else {
            return Err(VenusError::ReadFailed(-1));
        };
        match entry.node {
            Node::Fence => {
                let text = format!("{} {}\n", state.fence_completed, state.fence_last);
                let n = text.len().min(buf.len());
                buf[..n].copy_from_slice(&text.as_bytes()[..n]);
                Ok(n)
            }
            Node::Blob => {
                let Some(reply) = state.replies.get_mut(&handle).and_then(VecDeque::pop_front)
                else {
                    return Err(VenusError::ReadFailed(-1));
                };
                let n = reply.len().min(buf.len());
                buf[..n].copy_from_slice(&reply[..n]);
                Ok(n)
            }
            Node::Ctl | Node::Cmd => Ok(0),
        }
    }

    fn write(&mut self, handle: Handle, buf: &[u8]) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        let Some(entry) = state.nodes.get(&handle).cloned() else {
            return Err(VenusError::WriteFailed(-1));
        };
        if entry.node == Node::Cmd && state.fail_cmd {
            return Err(VenusError::WriteFailed(-1));
        }
        if entry.node == Node::Blob && state.fail_blob {
            return Err(VenusError::WriteFailed(-1));
        }
        state.writes.entry(handle).or_default().extend_from_slice(buf);
        match entry.node {
            Node::Ctl => {}
            Node::Fence => {
                let text = std::str::from_utf8(buf).map_err(|_| VenusError::WriteFailed(-1))?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    match words.next() {
                        Some("emit") => {
                            state.fence_last += 1;
                            if state.auto_complete {
                                state.fence_completed = state.fence_last;
                            }
                        }
                        Some("wait") => {
                            if let Some(target) =
                                words.next().and_then(|word| word.parse::<u64>().ok())
                                && state.auto_complete
                            {
                                state.fence_completed = target;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Node::Blob => {
                let text = std::str::from_utf8(buf).map_err(|_| VenusError::WriteFailed(-1))?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    match words.next() {
                        Some("alloc") => {
                            let slot: u32 = words.next().unwrap().parse().unwrap();
                            let size: usize = words.next().unwrap().parse().unwrap();
                            let resource = state.next_res;
                            state.next_res += 1;
                            state.blobs.insert(resource, (size, slot));
                            state
                                .replies
                                .entry(handle)
                                .or_default()
                                .push_back(format!("{resource} {size} {slot}\n").into_bytes());
                        }
                        Some("free") => {
                            let resource: u32 = words.next().unwrap().parse().unwrap();
                            state.blobs.remove(&resource);
                        }
                        _ => {}
                    }
                }
            }
            Node::Cmd => {}
        }
        Ok(buf.len())
    }

    fn close(&mut self, handle: Handle) {
        let mut state = self.state.borrow_mut();
        state.nodes.remove(&handle);
        state.clone_handles.remove(&handle);
        state.replies.remove(&handle);
    }

    fn segattach(
        &mut self,
        _attr: u32,
        class: &[u8],
        _va: usize,
        len: usize,
        fd: Handle,
    ) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        if len == 0 {
            return Err(VenusError::OutOfBounds);
        }
        let memory = vec![0u8; len].into_boxed_slice();
        let base = memory.as_ptr() as usize;
        state.segments.insert(base, memory);
        state.seg_calls.push((class.to_vec(), fd));
        Ok(base)
    }

    fn segdetach(&mut self, addr: usize) -> Result<(), VenusError> {
        let mut state = self.state.borrow_mut();
        if let Some(segment) = state.segments.remove(&addr) {
            state.detached_segments.push(segment.into_vec());
        }
        Ok(())
    }
}

pub fn test_display(width: u32, height: u32, scale: f32) -> r9_gpui::R9Display {
    r9_gpui::R9Display::with_scale(
        0,
        Rectangle::from_coords(0, 0, width as i32, height as i32),
        scale,
    )
}

pub fn display_with_draw(draw: MockDraw, width: u32, height: u32) -> r9_draw::Display<MockDraw> {
    r9_draw::Display::new(
        draw,
        Rectangle::from_coords(0, 0, width as i32, height as i32),
        r9_draw::RGBA32,
    )
}

pub fn make_tile(kind: r9_gpui::AtlasKind) -> r9_gpui::AtlasTile {
    r9_gpui::AtlasTile { kind, rect: r9_gpui::AtlasRect::new(1, 1, 8, 8), image: 1 }
}
