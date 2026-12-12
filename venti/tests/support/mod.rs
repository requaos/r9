//! Test devices: a counting device (does a dedup put write a payload?) and a
//! recording device (what order did the writes take?).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use venti::blockdev::{BlockDevice, DevError, MemDevice};

/// A shared counter a test reads while the device is inside a store.
#[derive(Clone, Default)]
pub struct Counter(Rc<Cell<u64>>);

impl Counter {
    pub fn get(&self) -> u64 {
        self.0.get()
    }

    fn add(&self, by: u64) {
        self.0.set(self.0.get() + by);
    }
}

/// A `MemDevice` that counts payload writes, payload bytes and flushes.
pub struct CountingDevice {
    inner: MemDevice,
    payload_start: u64,
    pub payload_writes: Counter,
    pub payload_bytes: Counter,
    pub flushes: Counter,
}

impl CountingDevice {
    pub fn new(inner: MemDevice, payload_start: u64) -> CountingDevice {
        CountingDevice {
            inner,
            payload_start,
            payload_writes: Counter::default(),
            payload_bytes: Counter::default(),
            flushes: Counter::default(),
        }
    }
}

impl BlockDevice for CountingDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        if offset >= self.payload_start && !buf.is_empty() {
            self.payload_writes.add(1);
            self.payload_bytes.add(buf.len() as u64);
        }
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.flushes.add(1);
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

/// One device operation, as the recording device saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Read { offset: u64, len: u64 },
    Write { offset: u64, len: u64 },
    Flush,
}

/// The log a recording device writes into.
#[derive(Clone, Default)]
pub struct Recorder(Rc<RefCell<Vec<Op>>>);

impl Recorder {
    pub fn ops(&self) -> Vec<Op> {
        self.0.borrow().clone()
    }

    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}

/// A `MemDevice` that records every operation in order.
pub struct RecordingDevice {
    inner: MemDevice,
    pub log: Recorder,
}

impl RecordingDevice {
    pub fn new(inner: MemDevice) -> RecordingDevice {
        RecordingDevice { inner, log: Recorder::default() }
    }
}

impl BlockDevice for RecordingDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.log.0.borrow_mut().push(Op::Read { offset, len: buf.len() as u64 });
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        self.log.0.borrow_mut().push(Op::Write { offset, len: buf.len() as u64 });
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.log.0.borrow_mut().push(Op::Flush);
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}
