//! `gfx05` — GFX-05: a triangle the host's Vulkan renders through Venus,
//! read back through the kernel and drawn into the scanout (plan 14-02's
//! T7; D-05).
//!
//! ```text
//! gfx05 [--base <path>] [--at <x> <y>] [--size <side>] [--no-draw] [--window [software|hook]]
//! ```
//!
//! Every line it prints begins `GFX05:`; the last is `GFX05-OK` with what
//! the run read back, or `GFX05-FAIL` with why.  Without a window manager
//! the frame is drawn at `--at` (16, 16 by default) in the scanout; `--no-draw`
//! renders, reads back and checks without drawing.  `--base` is where the
//! namespace shows the `#G` device — `/dev/gpu`, the library's default, or
//! the device's own name, `#G`, where nothing has bound it.
//!
//! `--window` shows the frame in the rio window the program was started
//! from, and holds it there: `software` uploads the bytes it read back into
//! the window's image for rio to composite — the control; `hook` (the
//! default) binds an image to the frame's blob and copies it to the
//! window's image, and the kernel's readback takes the rows out of the blob
//! into that image — D-05b, with userland never reading them.  `GFX05-OK`
//! says the copy was taken, not that the rows arrived: on a kernel without
//! the readback's rows a copy from a bound image is served from the image's
//! own pixels (a black square) as readily.  A grab of the window is the
//! proof of either mode.

#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::vec::Vec;

use gfx05::{CLEAR, DEFAULT_SIDE, Ids, Needs, Plan, to_bytes};
use r9_draw::{FsDrawTransport, Point, Rectangle, ZP};
use r9_venus::protocol::{Cs, INCOMPLETE, Reply, cmd, vk};
use r9_venus::{FsGpuTransport, FsOps, GpuResId, Ringless, VenusError};
use std::time::{Duration, Instant};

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

/// How a frame is shown in a rio window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Present {
    /// The bytes read back, uploaded into the window's image for rio to
    /// composite — the control.
    Software,
    /// The kernel's readback: an image bound to the frame's blob, copied to
    /// the window's image, which the kernel then fills from the blob.
    Hook,
}

/// Where the frame stands in the window: below the shell's first lines.
const FRAME_AT: (i32, i32) = (16, 48);

/// How long the frame is left in the window for a grab.
const HOLD: Duration = Duration::from_secs(6);

struct Args {
    base: String,
    at: (u32, u32),
    side: u32,
    draw: bool,
    window: Option<Present>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        base: String::from("/dev/gpu"),
        at: (16, 16),
        side: DEFAULT_SIDE,
        draw: true,
        window: None,
    };
    let words: Vec<String> = std::env::args().skip(1).collect();
    let mut at = 0;
    while let Some(word) = words.get(at) {
        at += 1;
        match word.as_str() {
            "--base" => {
                let base = words.get(at).ok_or("--base wants a path")?.clone();
                at += 1;
                if base.is_empty() {
                    return Err("--base wants a path".to_owned());
                }
                args.base = base;
            }
            "--at" => {
                let x = words.get(at).ok_or("--at wants x and y")?;
                let y = words.get(at + 1).ok_or("--at wants x and y")?;
                at += 2;
                args.at = (number(x)?, number(y)?);
            }
            "--size" => {
                let side = words.get(at).ok_or("--size wants a side")?;
                at += 1;
                args.side = number(side)?;
            }
            "--no-draw" => args.draw = false,
            "--window" => {
                args.window = Some(match words.get(at).map(String::as_str) {
                    Some("software") => {
                        at += 1;
                        Present::Software
                    }
                    Some("hook") => {
                        at += 1;
                        Present::Hook
                    }
                    _ => Present::Hook,
                });
            }
            "-h" | "--help" => {
                eprintln!(
                    "usage: gfx05 [--base <path>] [--at <x> <y>] [--size <side>] [--no-draw] \
                     [--window [software|hook]]"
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

    if let Some(how) = args.window {
        present_in_window(&pixels, &plan, frame_blob, how)?;
        client.free(frame_blob).map_err(say)?;
    } else {
        // Into the scanout, and gone.
        if args.draw {
            let side = plan.side;
            client.blit(frame_blob, (0, 0, side, side), args.at, side * 4).map_err(say)?;
            println!(
                "GFX05-OK triangle {side}x{side} drawn at {},{} in the scanout",
                args.at.0, args.at.1
            );
        } else {
            println!(
                "GFX05-OK triangle {}x{} read back and checked, not drawn",
                plan.side, plan.side
            );
        }
        client.free(frame_blob).map_err(say)?;
    }
    let mut batch = client.batch();
    plan.teardown(&mut batch);
    let replies = send(&client, &batch)?;
    all_ok(&replies)
}

/// Show the frame in the rio window this process was started from, at
/// [`FRAME_AT`] in the window.
fn present_in_window(
    pixels: &[u8],
    plan: &Plan,
    blob: GpuResId,
    how: Present,
) -> Result<(), String> {
    if !Path::new("/dev/winname").exists() {
        return Err("not started from a rio window: no /dev/winname".to_owned());
    }
    // rio composites a window's live image only for a client that has opened
    // the mouse.
    let _mouse = r9_draw::Mousectl::open().map_err(|why| format!("open /dev/mouse: {why}"))?;
    let mut display = r9_draw::Display::<FsDrawTransport>::connect()
        .map_err(|why| format!("open /dev/draw: {why}"))?;
    let window = display.screen_rect();
    let side = plan.side as i32;
    let origin = Point::new(window.min.x + FRAME_AT.0, window.min.y + FRAME_AT.1);
    let frame = Rectangle::new(origin, Point::new(origin.x + side, origin.y + side));
    println!(
        "GFX05: rio window {}x{} at {},{}..{},{}; the frame at {},{}",
        window.dx(),
        window.dy(),
        window.min.x,
        window.min.y,
        window.max.x,
        window.max.y,
        origin.x,
        origin.y
    );
    // A window client's screen is not id 0: `connect` attached the window's
    // image under its own id (`'n'`), and 0 is a private buffer nobody shows.
    let window_id = display.screen.id();
    let (copy, _frame_image): (Option<Vec<u8>>, Option<r9_draw::Image>) = match how {
        Present::Software => {
            // The blob is B, G, R, A; the upload takes R, G, B, A.
            let mut rgba = pixels.to_vec();
            for pixel in rgba.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            display.screen.load_rgba(frame, &rgba).map_err(|why| format!("load: {why}"))?;
            (None, None)
        }
        Present::Hook => {
            // An image as wide as the blob's rows, bound to it: the copy
            // below asks the kernel to take the source's pixels from the
            // blob, not from the image (D-05b: userland never reads them).
            let image = display
                .alloc_image(
                    Rectangle::new(ZP, Point::new(side, side)),
                    r9_draw::XRGB32,
                    false,
                    r9_draw::Color::BLACK,
                )
                .map_err(|why| format!("allocimage: {why}"))?;
            // The allocation is queued; the ctl write goes straight to the
            // kernel, which must know the image first.
            display.flush().map_err(|why| format!("flush: {why}"))?;
            display
                .ctl_write(&format!("bind-gpu {} {}\n", image.id(), blob))
                .map_err(|why| format!("bind-gpu: {why}"))?;
            println!(
                "GFX05: image {} bound to blob {blob}; the window's image is {window_id}",
                image.id()
            );
            let copy = r9_draw::wire::encode_draw(window_id, image.id(), 0, frame, ZP, ZP);
            // The image lives to the hold's end: its handle's drop frees it
            // in the kernel, and the copy is only now on its way.
            (Some(copy), Some(image))
        }
    };
    // The present: the upload's flush, or the copy itself.
    if let Some(copy) = &copy {
        display.write_opcodes(copy).map_err(|why| format!("draw: {why}"))?;
    }
    display.flush().map_err(|why| format!("flush: {why}"))?;
    println!("GFX05: the frame presented ({how:?})");
    println!("GFX05-OK triangle {}x{} in a rio window ({how:?})", plan.side, plan.side);
    // The mouse stays open: its close makes rio repaint the window from
    // its text, over the frame.
    let step = Duration::from_millis(250);
    let mut held = Duration::ZERO;
    while held < HOLD {
        std::thread::sleep(step);
        held += step;
    }
    Ok(())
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
