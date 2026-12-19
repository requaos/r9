//! GFX-05's plan against the host's own decoders, and its check against a
//! frame the plan itself says is right.
//!
//! `R9_VENUS_ORACLE` names the oracle built from the virglrenderer source
//! the host compiled (r9-venus's `protocol_tests.rs` says where from);
//! without it the first test says so and passes.

use std::path::PathBuf;
use std::process::Command;

use gfx05::{CLEAR, COLOUR_FORMAT, Ids, Plan, VERTICES, to_bytes};
use r9_venus::protocol::{Cs, Shape};

/// The ids as the run numbers them: from 1.
fn ids() -> Ids {
    let mut next = 1u64;
    Ids::number(|| {
        let id = next;
        next += 1;
        id
    })
}

fn plan() -> Plan {
    Plan::new(ids(), 128).expect("the plan")
}

#[test]
fn the_host_takes_every_batch_of_the_run() {
    let Some(oracle) = oracle() else {
        eprintln!("R9: the Venus oracle is not built; this test ran nothing");
        return;
    };
    let plan = plan();
    let mut batches: Vec<Cs> = Vec::new();
    let mut cs = Cs::new();
    cs.set_reply_stream(2, 0, 65536);
    plan.first(&mut cs).expect("writes");
    batches.push(cs);
    let mut cs = Cs::new();
    cs.set_reply_stream(2, 0, 65536);
    plan.device_objects(&mut cs, 0).expect("writes");
    batches.push(cs);
    let mut cs = Cs::new();
    cs.set_reply_stream(2, 0, 65536);
    plan.frame(&mut cs).expect("writes");
    batches.push(cs);
    let mut cs = Cs::new();
    cs.set_reply_stream(2, 0, 65536);
    plan.teardown(&mut cs);
    batches.push(cs);

    // One stream of the four: the decoders see the run's objects live from
    // the first batch to the last.  (Each batch's reply-stream command says
    // the same thing, so the last three are left out of the stream.)
    let mut stream = Vec::new();
    stream.extend_from_slice(batches[0].as_bytes().expect("the batch"));
    for batch in &batches[1..] {
        let bytes = batch.as_bytes().expect("the batch");
        stream.extend_from_slice(&bytes[batch.commands()[0].2..]);
    }
    let dir = std::env::temp_dir().join(format!("gfx05-oracle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let file = dir.join("stream.bin");
    std::fs::write(&file, &stream).expect("write the stream");
    let out = Command::new(oracle).arg("decode").arg(&file).output().expect("run the oracle");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "the host's decoders refused the run:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let lines = String::from_utf8_lossy(&out.stdout);
    let commands = lines.lines().filter(|line| line.starts_with("COMMAND ")).count();
    let wanted: usize = batches.iter().map(|batch| batch.commands().len()).sum::<usize>() - 3;
    assert_eq!(commands, wanted, "three of the four reply-stream commands are not in the stream");
    for batch in &batches {
        assert!(batch.len() <= 64 * 1024, "a batch is over one submission: {}", batch.len());
        assert!(batch.reply_len() < 4096, "{}", batch.reply_len());
    }
}

#[test]
fn every_batch_is_bounded_and_asks_for_every_reply() {
    let plan = plan();
    let mut batches: Vec<Cs> = Vec::new();
    for which in 0..4 {
        let mut cs = Cs::new();
        match which {
            0 => plan.first(&mut cs).unwrap(),
            1 => plan.device_objects(&mut cs, 0).unwrap(),
            2 => plan.frame(&mut cs).unwrap(),
            _ => plan.teardown(&mut cs),
        }
        cs.as_bytes().expect("bounded, whole words");
        assert!(
            cs.commands().iter().all(|(_, shape, _)| *shape != Shape::None),
            "a command asked for no reply"
        );
        batches.push(cs);
    }
    // The shaders are in the second batch, twice over: SPIR-V words.
    assert!(batches[1].len() > 2 * 124 * 4);
    // The frame's copy is the last recorded command before the end.
    let frame = batches[2].commands();
    assert_eq!(frame[frame.len() - 4].0, r9_venus::protocol::cmd::CMD_COPY_IMAGE_TO_BUFFER);
    assert_eq!(frame[frame.len() - 1].0, r9_venus::protocol::cmd::WAIT_FOR_FENCES);
}

#[test]
fn the_check_tells_the_triangle_from_anything_else() {
    let plan = plan();
    let mut frame = vec![0u8; plan.bytes() as usize];
    // Clear, then a disc about the centre in the vertices' average: a
    // stand-in for the rasteriser's work.
    let clear = to_bytes(CLEAR);
    let sum = |i: usize| (VERTICES[0][i] + VERTICES[1][i] + VERTICES[2][i]) / 3.0;
    let centre = to_bytes([sum(0), sum(1), sum(2), 1.0]);
    for pixel in frame.chunks_exact_mut(4) {
        pixel.copy_from_slice(&clear);
    }
    let (side, half) = (plan.side as i32, plan.side as i32 / 2);
    for y in half - 20..half + 20 {
        for x in half - 20..half + 20 {
            let at = (y * side + x) as usize * 4;
            frame[at..at + 4].copy_from_slice(&centre);
        }
    }
    let lines = plan.check(&frame).expect("the frame is the triangle");
    assert!(lines[1].contains(&format!("{:02x}", centre[0])), "{lines:?}");

    // A blank frame, a short one, a frame of zeros.
    assert!(plan.check(&vec![clear[0]; frame.len()]).is_err());
    assert!(plan.check(&frame[..frame.len() - 4]).is_err());
    assert!(plan.check(&vec![0u8; frame.len()]).is_err());
    // One format for both architectures: the scanout's bytes, B, G, R, A.
    assert_eq!(COLOUR_FORMAT, 44);
    assert_eq!(to_bytes([1.0, 0.0, 0.0, 1.0]), [0x00, 0x00, 0xff, 0xff]);
    assert_eq!(to_bytes(CLEAR), [0x40, 0x00, 0x00, 0xff]);
    assert!(Plan::new(ids(), 257).is_err());
    assert!(Plan::new(ids(), 0).is_err());
}

fn oracle() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("R9_VENUS_ORACLE") {
        let path = PathBuf::from(path);
        assert!(path.is_file(), "R9_VENUS_ORACLE names no file: {}", path.display());
        return Some(path);
    }
    None
}
