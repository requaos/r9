//! Recording `RexecOs`/`RexecChild` test double for production server tests.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use nettools::remote::exec::{RexecChild, RexecCommand, RexecOs};

#[derive(Default, Debug)]
pub struct OsTrace {
    pub events: Vec<String>,
    pub newns: Vec<String>,
    pub nolegacy: usize,
    pub spawns: Vec<RexecCommand>,
    pub logs: Vec<String>,
    pub current_user_calls: usize,
}

#[derive(Clone, Debug)]
pub enum ChildMode {
    Immediate,
    Hold,
    EchoStdin,
}

#[derive(Clone, Debug)]
pub struct ChildBehavior {
    pub mode: ChildMode,
    pub exit: i32,
    pub stdout: Vec<Vec<u8>>,
    pub stderr: Vec<Vec<u8>>,
}

impl Default for ChildBehavior {
    fn default() -> Self {
        Self { mode: ChildMode::Immediate, exit: 0, stdout: Vec::new(), stderr: Vec::new() }
    }
}

impl ChildBehavior {
    pub fn immediate(exit: i32) -> Self {
        Self { mode: ChildMode::Immediate, exit, stdout: Vec::new(), stderr: Vec::new() }
    }

    pub fn with_output(mut self, stdout: Vec<u8>, stderr: Vec<u8>) -> Self {
        if !stdout.is_empty() {
            self.stdout.push(stdout);
        }
        if !stderr.is_empty() {
            self.stderr.push(stderr);
        }
        self
    }

    pub fn hold(exit: i32) -> Self {
        Self { mode: ChildMode::Hold, exit, stdout: Vec::new(), stderr: Vec::new() }
    }

    pub fn echo(exit: i32, stderr: Vec<u8>) -> Self {
        let stderr = if stderr.is_empty() { Vec::new() } else { vec![stderr] };
        Self { mode: ChildMode::EchoStdin, exit, stdout: Vec::new(), stderr }
    }
}

#[derive(Default)]
struct OutState {
    chunks: VecDeque<Vec<u8>>,
    closed: bool,
}

pub struct OutputQueue {
    state: Mutex<OutState>,
    ready: Condvar,
}

impl OutputQueue {
    fn new(chunks: Vec<Vec<u8>>, closed: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(OutState { chunks: chunks.into(), closed }),
            ready: Condvar::new(),
        })
    }

    pub fn push(&self, data: Vec<u8>) {
        let mut state = self.state.lock().unwrap();
        if !state.closed {
            state.chunks.push_back(data);
            self.ready.notify_all();
        }
    }

    pub fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        self.ready.notify_all();
    }

    pub fn kill(&self) {
        let mut state = self.state.lock().unwrap();
        state.chunks.clear();
        state.closed = true;
        self.ready.notify_all();
    }

    fn reader(self: &Arc<Self>) -> QueueReader {
        QueueReader { queue: Arc::clone(self), current: Vec::new(), at: 0 }
    }
}

struct QueueReader {
    queue: Arc<OutputQueue>,
    current: Vec<u8>,
    at: usize,
}

impl Read for QueueReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.at >= self.current.len() {
            let mut state = self.queue.state.lock().unwrap();
            while state.chunks.is_empty() && !state.closed {
                state = self.queue.ready.wait(state).unwrap();
            }
            let Some(chunk) = state.chunks.pop_front() else {
                return Ok(0);
            };
            self.current = chunk;
            self.at = 0;
            drop(state);
        }
        let n = buf.len().min(self.current.len() - self.at);
        buf[..n].copy_from_slice(&self.current[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[derive(Default)]
pub struct StdinBuf {
    pub data: Vec<u8>,
    pub closed: bool,
}

struct StdinWriter {
    buf: Arc<Mutex<StdinBuf>>,
    child: Arc<FakeChildShared>,
}

impl Write for StdinWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut buf = self.buf.lock().unwrap();
        if buf.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        buf.data.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for StdinWriter {
    fn drop(&mut self) {
        {
            let mut buf = self.buf.lock().unwrap();
            if buf.closed {
                return;
            }
            buf.closed = true;
        }
        self.child.on_stdin_closed();
    }
}

pub struct FakeChildShared {
    pub pid: u32,
    pub stdin: Arc<Mutex<StdinBuf>>,
    pub stdout: Arc<OutputQueue>,
    pub stderr: Arc<OutputQueue>,
    killed: AtomicBool,
    done: Mutex<Option<i32>>,
    mode: ChildMode,
    exit: i32,
    stderr_chunks: Vec<Vec<u8>>,
    echo_done: AtomicBool,
}

impl FakeChildShared {
    fn new(pid: u32, behavior: &ChildBehavior) -> Arc<Self> {
        let closed = matches!(behavior.mode, ChildMode::Immediate);
        let echo = matches!(behavior.mode, ChildMode::EchoStdin);
        let stdout = OutputQueue::new(if echo { Vec::new() } else { behavior.stdout.clone() }, closed);
        let stderr = OutputQueue::new(if echo { Vec::new() } else { behavior.stderr.clone() }, closed);
        let done = matches!(behavior.mode, ChildMode::Immediate).then_some(behavior.exit);
        Arc::new(Self {
            pid,
            stdin: Arc::new(Mutex::new(StdinBuf::default())),
            stdout,
            stderr,
            killed: AtomicBool::new(false),
            done: Mutex::new(done),
            mode: behavior.mode.clone(),
            exit: behavior.exit,
            stderr_chunks: behavior.stderr.clone(),
            echo_done: AtomicBool::new(false),
        })
    }

    pub fn stdin_bytes(&self) -> Vec<u8> {
        self.stdin.lock().unwrap().data.clone()
    }

    pub fn stdin_closed(&self) -> bool {
        self.stdin.lock().unwrap().closed
    }

    pub fn killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    pub fn push_stdout(&self, data: Vec<u8>) {
        self.stdout.push(data);
    }

    pub fn push_stderr(&self, data: Vec<u8>) {
        self.stderr.push(data);
    }

    pub fn release(&self, exit: i32) {
        self.stdout.close();
        self.stderr.close();
        *self.done.lock().unwrap() = Some(exit);
    }

    pub fn kill(&self) {
        self.killed.store(true, Ordering::SeqCst);
        self.stdout.kill();
        self.stderr.kill();
        let mut done = self.done.lock().unwrap();
        if done.is_none() {
            *done = Some(1);
        }
    }

    fn on_stdin_closed(&self) {
        if !matches!(self.mode, ChildMode::EchoStdin) {
            return;
        }
        if self.echo_done.swap(true, Ordering::SeqCst) {
            return;
        }
        let data = self.stdin.lock().unwrap().data.clone();
        if !data.is_empty() {
            self.stdout.push(data);
        }
        for chunk in &self.stderr_chunks {
            self.stderr.push(chunk.clone());
        }
        self.stdout.close();
        self.stderr.close();
        *self.done.lock().unwrap() = Some(self.exit);
    }
}

pub struct FakeChild {
    shared: Arc<FakeChildShared>,
    stdin_taken: bool,
    stdout_taken: bool,
    stderr_taken: bool,
}

impl RexecChild for FakeChild {
    fn pid(&self) -> u32 {
        self.shared.pid
    }

    fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        if self.stdin_taken {
            return None;
        }
        self.stdin_taken = true;
        Some(Box::new(StdinWriter {
            buf: Arc::clone(&self.shared.stdin),
            child: Arc::clone(&self.shared),
        }))
    }

    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        if self.stdout_taken {
            return None;
        }
        self.stdout_taken = true;
        Some(Box::new(self.shared.stdout.reader()))
    }

    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        if self.stderr_taken {
            return None;
        }
        self.stderr_taken = true;
        Some(Box::new(self.shared.stderr.reader()))
    }

    fn try_wait(&mut self) -> Result<Option<i32>, String> {
        Ok(*self.shared.done.lock().unwrap())
    }

    fn kill(&mut self) {
        self.shared.kill();
    }
}

pub struct FakeOs {
    pub trace: Arc<Mutex<OsTrace>>,
    pub children: Arc<Mutex<Vec<Arc<FakeChildShared>>>>,
    pub behaviors: Arc<Mutex<VecDeque<ChildBehavior>>>,
    pub account: String,
    pub fail_newns: Option<String>,
    pub fail_nolegacy: Option<String>,
    pub fail_spawn: Option<String>,
}

static NEXT_PID: AtomicU32 = AtomicU32::new(4100);

impl FakeOs {
    pub fn new(account: &str, behaviors: Vec<ChildBehavior>) -> Self {
        Self {
            trace: Arc::new(Mutex::new(OsTrace::default())),
            children: Arc::new(Mutex::new(Vec::new())),
            behaviors: Arc::new(Mutex::new(behaviors.into())),
            account: account.to_string(),
            fail_newns: None,
            fail_nolegacy: None,
            fail_spawn: None,
        }
    }

    pub fn with_newns_failure(mut self, message: &str) -> Self {
        self.fail_newns = Some(message.to_string());
        self
    }

    pub fn with_nolegacy_failure(mut self, message: &str) -> Self {
        self.fail_nolegacy = Some(message.to_string());
        self
    }

    pub fn with_spawn_failure(mut self, message: &str) -> Self {
        self.fail_spawn = Some(message.to_string());
        self
    }

    pub fn child(&self, index: usize) -> Arc<FakeChildShared> {
        Arc::clone(&self.children.lock().unwrap()[index])
    }

    pub fn trace(&self) -> OsTraceSnapshot {
        let trace = self.trace.lock().unwrap();
        OsTraceSnapshot {
            events: trace.events.clone(),
            newns: trace.newns.clone(),
            nolegacy: trace.nolegacy,
            spawns: trace.spawns.clone(),
            logs: trace.logs.clone(),
            current_user_calls: trace.current_user_calls,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct OsTraceSnapshot {
    pub events: Vec<String>,
    pub newns: Vec<String>,
    pub nolegacy: usize,
    pub spawns: Vec<RexecCommand>,
    pub logs: Vec<String>,
    pub current_user_calls: usize,
}

impl RexecOs for FakeOs {
    fn current_user(&mut self) -> Result<String, String> {
        let mut trace = self.trace.lock().unwrap();
        trace.current_user_calls += 1;
        trace.events.push("current_user".into());
        Ok(self.account.clone())
    }

    fn newns(&mut self, user: &str) -> Result<(), String> {
        self.trace.lock().unwrap().newns.push(user.to_string());
        self.trace.lock().unwrap().events.push(format!("newns:{user}"));
        if let Some(message) = &self.fail_newns {
            return Err(message.clone());
        }
        Ok(())
    }

    fn nolegacy(&mut self) -> Result<(), String> {
        {
            let mut trace = self.trace.lock().unwrap();
            trace.nolegacy += 1;
            trace.events.push("nolegacy".into());
        }
        if let Some(message) = &self.fail_nolegacy {
            return Err(message.clone());
        }
        Ok(())
    }

    fn spawn(&mut self, command: &RexecCommand) -> Result<Box<dyn RexecChild>, String> {
        {
            let mut trace = self.trace.lock().unwrap();
            trace.spawns.push(command.clone());
            trace.events.push(format!("spawn:{}", command.args.join(" ")));
        }
        if let Some(message) = &self.fail_spawn {
            return Err(message.clone());
        }
        let behavior = self
            .behaviors
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(ChildBehavior::default);
        let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
        let shared = FakeChildShared::new(pid, &behavior);
        self.children.lock().unwrap().push(Arc::clone(&shared));
        Ok(Box::new(FakeChild {
            shared,
            stdin_taken: false,
            stdout_taken: false,
            stderr_taken: false,
        }))
    }

    fn log(&mut self, line: &str) {
        let mut trace = self.trace.lock().unwrap();
        trace.logs.push(line.to_string());
        trace.events.push(format!("log:{line}"));
    }
}

