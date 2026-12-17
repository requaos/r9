#![forbid(unsafe_code)]

use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use drawstress::{DrawOpts, ForkOpts, Gaps, Mode, draw_batch, epoch_ms, parse_args};
use r9_draw::geom::Rectangle;
use r9_draw::{Color, Display, GREY8, RGBA32};

fn main() -> ExitCode {
    let args: Vec<String> =
        std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let result = match parse_args(&args) {
        Ok(Mode::Draw(opts)) => draw(&opts),
        Ok(Mode::Fork(opts)) => fork(&opts),
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("drawstress: {e}");
            ExitCode::FAILURE
        }
    }
}

fn draw(o: &DrawOpts) -> Result<(), String> {
    let name = &o.name;
    let connected = if o.window { Display::connect() } else { Display::connect_root() };
    let mut display = connected.map_err(|e| format!("draw {name}: connect: {e}"))?;
    let screen = display.screen_rect();
    let channel = display.channel();
    let err = |what: &str, e: std::io::Error| format!("draw {name}: {what}: {e}");
    let target = if o.window {
        None
    } else {
        Some(
            display
                .alloc_image(screen, channel, false, Color::BLACK)
                .map_err(|e| err("alloc", e))?,
        )
    };
    let (dst, r) = match &target {
        Some(img) => (img.id(), img.rect()),
        None => (display.screen.id(), screen),
    };
    let one = Rectangle::from_coords(0, 0, 1, 1);
    let src =
        display.alloc_image(one, RGBA32, true, Color(o.color)).map_err(|e| err("alloc", e))?;
    let mask = display.alloc_image(one, GREY8, true, Color::WHITE).map_err(|e| err("alloc", e))?;
    display.flush().map_err(|e| err("flush", e))?;
    let batch = draw_batch(dst, src.id(), mask.id(), r, o.bytes);
    if let Some((ready, peer)) = &o.sync {
        std::fs::write(ready, b"ready\n").map_err(|e| err("ready", e))?;
        let limit = Instant::now() + Duration::from_secs(60);
        while !std::path::Path::new(peer).exists() {
            if Instant::now() >= limit {
                return Err(format!("draw {name}: timed out waiting for {peer}"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    println!(
        "drawstress: draw {name} start t={} dst={dst} rect={} {} {} {} packets={} bytes={}",
        epoch_ms(),
        r.min.x,
        r.min.y,
        r.max.x,
        r.max.y,
        batch.len() / 45,
        batch.len()
    );
    let deadline = Instant::now() + Duration::from_secs(o.secs);
    let (mut writes, mut longest) = (0u64, 0u64);
    let begun = epoch_ms();
    while Instant::now() < deadline {
        let t0 = epoch_ms();
        display.write_opcodes(&batch).map_err(|e| err("write", e))?;
        let t1 = epoch_ms();
        if o.window {
            display.flush().map_err(|e| err("flush", e))?;
        }
        writes += 1;
        longest = longest.max(t1 - t0);
        println!("R9DS-DRAW {name} write={writes} start={t0} end={t1} ms={}", t1 - t0);
    }
    drop((src, mask, target));
    display.flush().map_err(|e| err("flush", e))?;
    println!(
        "drawstress: draw {name} done writes={writes} max_write_ms={longest} total_ms={}",
        epoch_ms() - begun
    );
    Ok(())
}

fn fork(o: &ForkOpts) -> Result<(), String> {
    let begun = Instant::now();
    let deadline = begun + Duration::from_secs(o.secs);
    let (mut forks, mut failed) = (0u64, 0u64);
    let mut gaps = Gaps::default();
    println!("drawstress: fork start t={} prog={}", epoch_ms(), o.prog);
    gaps.mark(epoch_ms());
    let done = || !o.until.is_empty() && o.until.iter().all(|f| std::path::Path::new(f).exists());
    while Instant::now() < deadline && !done() {
        forks += 1;
        let line = format!("R9DS-FORK n={forks} t={}", epoch_ms());
        match Command::new(&o.prog).arg(line).status() {
            Ok(status) if status.success() => {}
            _ => failed += 1,
        }
        gaps.mark(epoch_ms());
    }
    let ms = begun.elapsed().as_millis().max(1) as u64;
    println!(
        "drawstress: fork done forks={forks} failed={failed} ms={ms} per_sec={:.1} max_gap_ms={} until={}",
        forks as f64 * 1000.0 / ms as f64,
        gaps.max,
        if o.until.is_empty() {
            "unset"
        } else if done() {
            "met"
        } else {
            "timed-out"
        }
    );
    if failed > 0 { Err(format!("fork: {failed} of {forks} runs failed")) } else { Ok(()) }
}
