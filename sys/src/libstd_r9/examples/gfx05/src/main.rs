//! `gfx05` — GFX-05: a triangle the host's Vulkan renders through Venus,
//! read back through the kernel and drawn into the scanout (plan 14-02's
//! T7; D-05).
//!
//! ```text
//! gfx05 [--at <x> <y>] [--size <side>] [--no-draw]
//! ```
//!
//! Every line it prints begins `GFX05:`; the last is `GFX05-OK` with what
//! the run read back, or `GFX05-FAIL` with why.  Without a window manager
//! the frame is drawn at `--at` (16, 16 by default) in the scanout; `--no-draw`
//! renders, reads back and checks without drawing.

#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::vec::Vec;

use gfx05::{DEFAULT_SIDE, Ids, Plan};
use r9_venus::protocol::{Reply, vk};
use r9_venus::{FsGpuTransport, FsOps, Ringless, VenusError};

/// The `#G` nodes over the r9 std's files.
struct StdFs {
    files: Vec<Option<File>>,
}

impl FsOps for StdFs {
    fn open(&mut self, path: &[u8], mode: u32) -> Result<i32, i32> {
        // The transport's paths end in a NUL.
        let path = std::str::from_utf8(path).map_err(|_| -1)?.trim_end_matches('\0');
        let file = OpenOptions::new().read(mode != 1).write(mode != 0).open(path).map_err(errno)?;
        self.files.push(Some(file));
        Ok(self.files.len() as i32 - 1)
    }

    fn read(&mut self, fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
        self.file(fd)?.read(buf).map_err(errno)
    }

    fn write(&mut self, fd: i32, buf: &[u8]) -> Result<usize, i32> {
        self.file(fd)?.write(buf).map_err(errno)
    }

    fn close(&mut self, fd: i32) {
        if let Some(file) = self.files.get_mut(fd as usize) {
            *file = None;
        }
    }

    // GFX-05 reads everything back through the kernel's `load`: it maps
    // nothing.
    fn segattach_fd(&mut self, _: u32, _: &[u8], _: usize, _: usize, _: i32) -> Result<usize, i32> {
        Err(-1)
    }

    fn segdetach(&mut self, _: usize) -> Result<(), i32> {
        Err(-1)
    }
}

impl StdFs {
    fn file(&mut self, fd: i32) -> Result<&mut File, i32> {
        self.files.get_mut(fd as usize).and_then(|file| file.as_mut()).ok_or(-1)
    }
}

/// An r9 error as the transport's `i32`.
fn errno(error: std::io::Error) -> i32 {
    error.raw_os_error().unwrap_or(-1)
}

struct Args {
    at: (u32, u32),
    side: u32,
    draw: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args { at: (16, 16), side: DEFAULT_SIDE, draw: true };
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--at" => {
                let x = words.next().ok_or("--at wants x and y")?;
                let y = words.next().ok_or("--at wants x and y")?;
                args.at = (number(&x)?, number(&y)?);
            }
            "--size" => args.side = number(&words.next().ok_or("--size wants a side")?)?,
            "--no-draw" => args.draw = false,
            "-h" | "--help" => {
                eprintln!("usage: gfx05 [--at <x> <y>] [--size <side>] [--no-draw]");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(args)
}

fn number(word: &str) -> Result<u32, String> {
    word.parse().map_err(|_| format!("not a number: {word}"))
}

fn main() {
    if let Err(why) = run() {
        eprintln!("GFX05-FAIL {why}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let client = Ringless::open(FsGpuTransport::new(StdFs { files: Vec::new() })).map_err(say)?;
    let ids = Ids::number(|| client.new_object());
    let plan = Plan::new(ids, args.side)?;
    println!("GFX05: context {}, reply blob {}", client.ctx.ctx_id, client.reply_resource);

    // The instance, its physical device and the memory types.
    let mut batch = client.batch();
    plan.first(&mut batch).map_err(|e| e.to_string())?;
    let replies = client.submit(&batch).map_err(say)?;
    all_ok(&replies)?;
    let memory = replies
        .iter()
        .find(|reply| reply.memory.is_some())
        .and_then(|reply| reply.memory.clone())
        .ok_or("the physical device's memory properties did not come back")?;
    let wanted = vk::MEMORY_PROPERTY_HOST_VISIBLE | vk::MEMORY_PROPERTY_HOST_COHERENT;
    // The readback memory must be host-visible for the kernel to export it;
    // coherent, the host's writes are the blob's bytes.
    let memory_type = memory
        .find_type(wanted)
        .or_else(|| memory.find_type(vk::MEMORY_PROPERTY_HOST_VISIBLE))
        .ok_or("the physical device has no host-visible memory type")?;
    let flags = memory.memory_types[memory_type as usize].property_flags;
    println!(
        "GFX05: physical device {} has {} memory types; the frame's is {memory_type} (flags {flags:#x})",
        ids.physical_device,
        memory.memory_types.len()
    );

    // The device and the frame's objects; then the kernel exports the
    // readback memory.
    let mut batch = client.batch();
    plan.device_objects(&mut batch, memory_type).map_err(|e| e.to_string())?;
    let replies = client.submit(&batch).map_err(say)?;
    all_ok(&replies)?;
    let frame_blob = client.export_memory(ids.memory, plan.bytes()).map_err(say)?;
    println!(
        "GFX05: device {}, readback memory {} exported as blob {frame_blob}",
        ids.device, ids.memory
    );

    // The frame.
    let mut batch = client.batch();
    plan.frame(&mut batch).map_err(|e| e.to_string())?;
    let replies = client.submit(&batch).map_err(say)?;
    all_ok(&replies)?;
    println!("GFX05: a frame of {} vertices rendered and copied, its fence waited for", 3);

    // The frame's bytes, from the blob, and what they must be.
    let mut pixels = vec![0u8; plan.bytes() as usize];
    client.load(frame_blob, 0, &mut pixels).map_err(say)?;
    let lines = plan.check(&pixels)?;
    for line in lines {
        println!("GFX05: {line}");
    }

    // Into the scanout, and gone.
    if args.draw {
        let side = plan.side;
        client.blit(frame_blob, (0, 0, side, side), args.at, side * 4).map_err(say)?;
        println!(
            "GFX05-OK triangle {side}x{side} drawn at {},{} in the scanout",
            args.at.0, args.at.1
        );
    } else {
        println!("GFX05-OK triangle {}x{} read back and checked, not drawn", plan.side, plan.side);
    }
    client.free(frame_blob).map_err(say)?;
    let mut batch = client.batch();
    plan.teardown(&mut batch);
    let replies = client.submit(&batch).map_err(say)?;
    all_ok(&replies)
}

/// Every reply says success.
fn all_ok(replies: &[Reply]) -> Result<(), String> {
    replies
        .iter()
        .find(|reply| !reply.is_ok())
        .map(|reply| {
            Err(format!("command {} answered VkResult {}", reply.cmd_type, reply.ret.unwrap_or(0)))
        })
        .unwrap_or(Ok(()))
}

fn say(error: VenusError) -> String {
    error.to_string()
}
