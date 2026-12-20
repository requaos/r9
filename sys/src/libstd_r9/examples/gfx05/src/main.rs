//! `gfx05` — GFX-05: a triangle the host's Vulkan renders through Venus,
//! read back through the kernel and drawn into the scanout (plan 14-02's
//! T7; D-05).
//!
//! ```text
//! gfx05 [--base <path>] [--at <x> <y>] [--size <side>] [--no-draw]
//! ```
//!
//! Every line it prints begins `GFX05:`; the last is `GFX05-OK` with what
//! the run read back, or `GFX05-FAIL` with why.  Without a window manager
//! the frame is drawn at `--at` (16, 16 by default) in the scanout; `--no-draw`
//! renders, reads back and checks without drawing.  `--base` is where the
//! namespace shows the `#G` device — `/dev/gpu`, the library's default, or
//! the device's own name, `#G`, where nothing has bound it.

#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::vec::Vec;

use gfx05::{CLEAR, DEFAULT_SIDE, Ids, Needs, Plan, to_bytes};
use r9_venus::protocol::{Cs, INCOMPLETE, Reply, cmd, vk};
use r9_venus::{FsGpuTransport, FsOps, GpuResId, Ringless, VenusError};
use std::time::Instant;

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
    base: String,
    at: (u32, u32),
    side: u32,
    draw: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args =
        Args { base: String::from("/dev/gpu"), at: (16, 16), side: DEFAULT_SIDE, draw: true };
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--base" => {
                let base = words.next().ok_or("--base wants a path")?;
                if base.is_empty() {
                    return Err("--base wants a path".to_owned());
                }
                args.base = base;
            }
            "--at" => {
                let x = words.next().ok_or("--at wants x and y")?;
                let y = words.next().ok_or("--at wants x and y")?;
                args.at = (number(&x)?, number(&y)?);
            }
            "--size" => args.side = number(&words.next().ok_or("--size wants a side")?)?,
            "--no-draw" => args.draw = false,
            "-h" | "--help" => {
                eprintln!(
                    "usage: gfx05 [--base <path>] [--at <x> <y>] [--size <side>] [--no-draw]"
                );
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
    let client = Ringless::open(FsGpuTransport::with_base(
        StdFs { files: Vec::new() },
        args.base.as_bytes(),
    ))
    .map_err(say)?;
    let ids = Ids::number(|| client.new_object());
    let plan = Plan::new(ids, args.side)?;
    println!("GFX05: context {}, reply blob {}", client.ctx.ctx_id, client.reply_resource);

    // The instance, its physical device and the memory types.
    let mut batch = client.batch();
    plan.first(&mut batch).map_err(|e| e.to_string())?;
    let replies = send(&client, &batch)?;
    all_ok(&replies)?;
    let enumeration = replies
        .iter()
        .find(|reply| reply.count.is_some())
        .ok_or("the physical devices did not come back")?;
    let devices = enumeration.count.unwrap_or(0);
    if devices == 0 {
        return Err("the host has no physical device".to_owned());
    }
    println!(
        "GFX05: instance {}; the host has {devices}{} physical device(s); the frame's is the first, {}",
        ids.instance,
        if enumeration.ret == Some(INCOMPLETE) { " at least" } else { "" },
        ids.physical_device
    );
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

    // The device and the frame's buffer and image; what the device says
    // each needs of its memory.
    let mut batch = client.batch();
    plan.device_objects(&mut batch).map_err(|e| e.to_string())?;
    let replies = send(&client, &batch)?;
    all_ok(&replies)?;
    let needs = Needs::from_replies(&replies)?;
    println!(
        "GFX05: device {}; the device wants {} bytes (alignment {}) for the buffer's memory and {} (alignment {}) for the image's, whose pixels are {}",
        ids.device,
        needs.buffer.size,
        needs.buffer.alignment,
        needs.image.size,
        needs.image.alignment,
        plan.bytes()
    );
    for (what, bits) in
        [("the buffer", needs.buffer.memory_type_bits), ("the image", needs.image.memory_type_bits)]
    {
        if bits & (1 << memory_type) == 0 {
            return Err(format!(
                "memory type {memory_type} is not one of {what}'s (bits {bits:#x})"
            ));
        }
    }

    // The two memories and the frame's other objects; then the kernel
    // exports the readback memory.
    let mut batch = client.batch();
    plan.memory_objects(&mut batch, memory_type, needs).map_err(|e| e.to_string())?;
    let replies = send(&client, &batch)?;
    all_ok(&replies)?;
    let frame_blob = client.export_memory(ids.memory, plan.bytes()).map_err(say)?;
    println!(
        "GFX05: device {}, readback memory {} exported as blob {frame_blob}",
        ids.device, ids.memory
    );
    peek(&client, frame_blob, "the readback blob before the frame");

    // The frame.
    let mut batch = client.batch();
    plan.frame(&mut batch).map_err(|e| e.to_string())?;
    let replies = send(&client, &batch)?;
    all_ok(&replies)?;
    println!("GFX05: a frame of {} vertices rendered and copied, its fence waited for", 3);

    // The frame's bytes, from the blob, and what they must be.
    let mut pixels = vec![0u8; plan.bytes() as usize];
    client.load(frame_blob, 0, &mut pixels).map_err(say)?;
    let lines = match plan.check(&pixels) {
        Ok(lines) => lines,
        Err(why) => {
            describe(&pixels, plan.side);
            return Err(why);
        }
    };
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
    let replies = send(&client, &batch)?;
    all_ok(&replies)
}

/// Every reply says success.
/// Every reply a success — an enumeration's `VK_INCOMPLETE` aside: the host
/// has more physical devices than the room, and the frame's is the first.
fn all_ok(replies: &[Reply]) -> Result<(), String> {
    replies
        .iter()
        .find(|reply| !reply.is_ok() && !a_full_enumeration(reply))
        .map(|reply| {
            Err(format!("command {} answered VkResult {}", reply.cmd_type, reply.ret.unwrap_or(0)))
        })
        .unwrap_or(Ok(()))
}

/// An enumeration that answered `VK_INCOMPLETE`.
fn a_full_enumeration(reply: &Reply) -> bool {
    reply.cmd_type == cmd::ENUMERATE_PHYSICAL_DEVICES && reply.ret == Some(INCOMPLETE)
}

fn say(error: VenusError) -> String {
    error.to_string()
}

/// Send a batch; when its replies cannot be read, say first what went
/// over and what came back — the words at the start of each.
fn send(client: &Ringless<FsGpuTransport<StdFs>>, batch: &Cs) -> Result<Vec<Reply>, String> {
    let started = Instant::now();
    match client.submit(batch) {
        Ok(replies) => {
            let ms = started.elapsed().as_millis();
            println!(
                "GFX05: a batch of {} words answered in {ms} ms, {} replies",
                batch.len() / 4,
                replies.len()
            );
            Ok(replies)
        }
        Err(why) => {
            if let Ok(sent) = batch.as_bytes() {
                println!("GFX05: the batch, {} words: {}", sent.len() / 4, words(sent, 48));
            }
            let mut got = vec![0u8; batch.reply_len().min(256)];
            if client.load(client.reply_resource, 0, &mut got).is_ok() {
                println!("GFX05: the reply blob: {}", words(&got, 64));
            }
            Err(say(why))
        }
    }
}

/// The first bytes of a blob, for the record: what the readback path shows.
fn peek(client: &Ringless<FsGpuTransport<StdFs>>, blob: GpuResId, what: &str) {
    let mut head = [0u8; 64];
    if client.load(blob, 0, &mut head).is_ok() {
        println!("GFX05: {what}: {}", words(&head, 16));
    }
}

/// What a frame holds when it is not the triangle: its most common bytes,
/// and every row that is not the clear colour, as pixels.
fn describe(pixels: &[u8], side: u32) {
    let mut count = [0usize; 256];
    for byte in pixels {
        count[*byte as usize] += 1;
    }
    let mut common: Vec<(usize, u8)> =
        count.iter().enumerate().map(|(byte, n)| (*n, byte as u8)).collect();
    common.sort_by_key(|&(n, _)| std::cmp::Reverse(n));
    let common: Vec<String> =
        common[..4].iter().map(|(n, byte)| format!("{byte:02x} × {n}")).collect();
    println!("GFX05: the frame's most common bytes: {}", common.join(", "));
    let clear = to_bytes(CLEAR);
    let (mut clear_rows, mut other_rows) = (0usize, 0usize);
    for (y, row) in pixels.chunks_exact(side as usize * 4).enumerate() {
        if row.chunks_exact(4).all(|pixel| pixel == clear) {
            clear_rows += 1;
            continue;
        }
        other_rows += 1;
        let hex: String = row.iter().map(|byte| format!("{byte:02x}")).collect();
        println!("GFX05-PIXEL {y}: {hex}");
    }
    println!("GFX05: {clear_rows} rows are the clear colour alone, {other_rows} are not");
}

/// The first `n` words of a stream, byte for byte as they go over.
fn words(bytes: &[u8], n: usize) -> String {
    bytes
        .chunks_exact(4)
        .take(n)
        .map(|word| format!("{:02x}{:02x}{:02x}{:02x}", word[0], word[1], word[2], word[3]))
        .collect::<Vec<_>>()
        .join(" ")
}
