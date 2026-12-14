//! Command-line front ends for the image codecs and GUI tools.

use std::io::{self, Read, Write};

use crate::canvas::Draw;
use crate::codec::{self, Format};
use crate::pixel::{Image, Rgba};
use crate::viewers;
use crate::ops;

pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    match dispatch(tool, args, stdin, stdout, stderr) {
        Ok(()) => 0,
        Err(err) => {
            let _ = writeln!(stderr, "{tool}: {err}");
            1
        }
    }
}

fn dispatch(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    match tool {
        "bmp" | "gif" | "ico" | "jpg" | "png" | "ppm" | "tga" | "yuv" | "v210" => {
            encode_tool(tool, args, stdin, stdout)
        }
        "togif" | "toico" | "topng" | "toppm" => decode_tool(tool, args, stdin, stdout),
        "crop" => crop_tool(args, stdin, stdout),
        "resample" => resample_tool(args, stdin, stdout),
        "colors" => colors_tool(args, stdout),
        "tweak" => tweak_tool(args, stdin, stdout),
        "getmap" => getmap_tool(args, stdin, stdout),
        "mug" => mug_tool(args, stdin, stdout),
        "vt" => vt_tool(args, stdin, stdout),
        "page" => page_tool(args, stdin, stdout),
        "clock" => clock_tool(args, stdout),
        "mclock" => mclock_tool(args, stdout),
        "lens" => lens_tool(args, stdin, stdout),
        "stats" => stats_tool(args, stdin, stdout),
        "winwatch" => winwatch_tool(args, stdin, stdout),
        "faces" => faces_tool(args, stdin, stdout),
        "screenlock" => screenlock_tool(args, stdout),
        "kbmap" => kbmap_tool(args, stdin, stdout),
        "awd" => awd_tool(args, stdout),
        "gview" => gview_tool(args, stdin, stdout),
        "plot" | "graph" => graph_tool(tool, args, stdin, stdout),
        "scat" => image_or_summary("scat", args, stdout, viewers::sky_image),
        "astro" => astro_tool(args, stdin, stdout),
        "map" => map_tool(args, stdout),
        "abaco" => abaco_tool(args, stdin, stdout),
        "vncs" => vncs_tool(args, stdout),
        "vncv" => vncv_tool(args, stdin, stdout),
        other => {
            let _ = writeln!(stderr, "unknown tool {other}");
            Err("unknown tool".into())
        }
    }
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|arg| arg == flag).and_then(|index| args.get(index + 1)).map(String::as_str)
}

const VALUE_FLAGS: &[&str] =
    &["-o", "-w", "-h", "-f", "-b", "-c", "-s", "-g", "-z", "-p", "-k", "-n", "-d", "-q"];

fn operand(args: &[String]) -> Option<&str> {
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
            continue;
        }
        if arg.starts_with('-') {
            skip = VALUE_FLAGS.contains(&arg.as_str());
            continue;
        }
        return Some(arg.as_str());
    }
    None
}

fn read_input(args: &[String], stdin: &mut dyn Read) -> Result<Vec<u8>, String> {
    if let Some(path) = operand(args) {
        std::fs::read(path).map_err(|err| err.to_string())
    } else {
        let mut data = Vec::new();
        stdin.read_to_end(&mut data).map_err(|err| err.to_string())?;
        Ok(data)
    }
}

fn read_text(args: &[String], stdin: &mut dyn Read) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&read_input(args, stdin)?).to_string())
}

fn write_output(args: &[String], stdout: &mut dyn Write, data: &[u8]) -> Result<(), String> {
    if let Some(path) = flag_value(args, "-o").or_else(|| args.iter().filter(|arg| !arg.starts_with('-')).nth(1).map(String::as_str)) {
        std::fs::write(path, data).map_err(|err| err.to_string())
    } else {
        stdout.write_all(data).map_err(|err| err.to_string())
    }
}

fn decode_any(data: &[u8]) -> Result<Image, String> {
    if data.len() >= 60
        && let Ok(image) = codec::decode_plan9(data) {
            return Ok(image);
        }
    codec::decode(data, None)
}

fn encode_tool(tool: &str, args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let format = Format::from_name(tool).ok_or("unknown format")?;
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    let encoded = codec::encode(&image, format);
    write_output(args, stdout, &encoded)
}

fn decode_tool(tool: &str, args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let format = Format::from_name(tool.trim_start_matches("to")).ok_or("unknown format")?;
    let data = read_input(args, stdin)?;
    let image = codec::decode(&data, Some(format))?;
    write_output(args, stdout, &codec::encode_plan9(&image))
}

fn crop_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    let numbers: Vec<i32> = args
        .iter()
        .filter(|arg| arg.chars().all(|ch| ch.is_ascii_digit() || ch == '-'))
        .filter_map(|arg| arg.parse().ok())
        .collect();
    let (x, y, w, h) = match numbers.as_slice() {
        [x, y, w, h] => (*x, *y, *w, *h),
        _ => return Err("usage: crop x y width height".into()),
    };
    let result = ops::crop(&image, x, y, w, h);
    write_output(args, stdout, &codec::encode(&result, Format::Ppm))
}

fn resample_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    let width = flag_value(args, "-w").and_then(|value| value.parse().ok()).unwrap_or(image.width * 2);
    let height = flag_value(args, "-h").and_then(|value| value.parse().ok()).unwrap_or(image.height * 2);
    let filter = match flag_value(args, "-f").unwrap_or("bilinear") {
        "nearest" => ops::Filter::Nearest,
        "lanczos" => ops::Filter::Lanczos,
        _ => ops::Filter::Bilinear,
    };
    let result = ops::resample(&image, width, height, filter);
    write_output(args, stdout, &codec::encode(&result, Format::Ppm))
}

fn colors_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    if args.iter().any(|arg| arg == "-t") {
        for (name, value) in ops::named_colors() {
            let _ = writeln!(stdout, "{name}\t#{value:06x}");
        }
        return Ok(());
    }
    if should_run_windowed(args) {
        return run_win_gui(None, |w, h, _| ops::color_chart(w as i32, h as i32));
    }
    write_output(args, stdout, &codec::encode(&ops::color_chart(320, 200), Format::Ppm))
}

fn tweak_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    let adjustment = ops::Adjustment {
        brightness: flag_value(args, "-b").and_then(|value| value.parse().ok()).unwrap_or(0.0),
        contrast: flag_value(args, "-c").and_then(|value| value.parse().ok()).unwrap_or(1.0),
        saturation: flag_value(args, "-s").and_then(|value| value.parse().ok()).unwrap_or(1.0),
        gamma: flag_value(args, "-g").and_then(|value| value.parse().ok()).unwrap_or(1.0),
    };
    let result = ops::tweak(&image, adjustment);
    write_output(args, stdout, &codec::encode(&result, Format::Ppm))
}

fn getmap_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    for color in ops::getmap(&image) {
        let _ = writeln!(stdout, "{} {} {} {}", color.r, color.g, color.b, color.a);
    }
    Ok(())
}

fn mug_tool(args: &[String], _stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let output = flag_value(args, "-o");
    let paths: Vec<&String> = args
        .iter()
        .filter(|arg| !arg.starts_with('-') && arg.as_str() != "mug" && Some(arg.as_str()) != output)
        .collect();
    let mut entries = Vec::new();
    for path in paths {
        let data = std::fs::read(path).map_err(|err| err.to_string())?;
        let image = decode_any(&data)?;
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        entries.push((name, image));
    }
    if entries.is_empty() {
        return Err("usage: mug [-o out.ppm] file ...".into());
    }
    let sheet = ops::contact_sheet(&entries, 120, 100, 4);
    write_output(args, stdout, &codec::encode(&sheet, Format::Ppm))
}

fn vt_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let cols = flag_value(args, "-s").and_then(|value| value.split_once('x')).map_or(80, |(cols, _)| cols.parse().unwrap_or(80));
    let rows = flag_value(args, "-s").and_then(|value| value.split_once('x')).map_or(24, |(_, rows)| rows.parse().unwrap_or(24));
    let text = read_text(args, stdin)?;
    let mut terminal = crate::vt::Terminal::new(cols, rows);
    terminal.feed_str(&text);
    if let Some(path) = flag_value(args, "-o") {
        std::fs::write(path, codec::encode(&crate::vt::render(&terminal), Format::Ppm)).map_err(|err| err.to_string())
    } else {
        let _ = writeln!(stdout, "{}", terminal.text());
        Ok(())
    }
}

fn page_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let pages: Vec<viewers::Page> = text
        .split('\u{c}')
        .enumerate()
        .map(|(index, body)| viewers::Page { title: format!("page {}", index + 1), body: body.to_string() })
        .collect();
    let mut viewer = viewers::PageViewer::new(if pages.is_empty() { vec![viewers::Page { title: "empty".into(), body: String::new() }] } else { pages });
    let next = flag_value(args, "-n").and_then(|value| value.parse::<usize>().ok()).unwrap_or(0);
    for _ in 0..next {
        viewer.next_page();
    }
    write_output(args, stdout, &codec::encode(&viewer.render(500, 400), Format::Ppm))
}

fn clock_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let explicit_h = flag_value(args, "-h").and_then(|value| value.parse().ok());
    let explicit_m = flag_value(args, "-m").and_then(|value| value.parse().ok());
    let explicit_s = flag_value(args, "-s").and_then(|value| value.parse().ok());
    if should_run_windowed(args) {
        let base_secs: u64 = if explicit_h.is_some() || explicit_m.is_some() || explicit_s.is_some() {
            u64::from(explicit_h.unwrap_or(12)) * 3600
                + u64::from(explicit_m.unwrap_or(0)) * 60
                + u64::from(explicit_s.unwrap_or(0))
        } else {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(12 * 3600)
        };
        return run_win_gui(Some(1000), move |w, h, tick| {
            let secs = base_secs.wrapping_add(tick as u64);
            let hh = ((secs / 3600) % 24) as u32;
            let mm = ((secs / 60) % 60) as u32;
            let ss = (secs % 60) as u32;
            let side = w.min(h).max(16);
            let dial = viewers::clock_image(hh, mm, ss, side);
            center_on_canvas(&dial, w, h, Rgba::WHITE)
        });
    }
    let hour = explicit_h.unwrap_or(12);
    let minute = explicit_m.unwrap_or(0);
    let second = explicit_s.unwrap_or(0);
    write_output(args, stdout, &codec::encode(&viewers::clock_image(hour, minute, second, 200), Format::Ppm))
}

fn mclock_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let zones = flag_value(args, "-z").map(|value| value.parse().unwrap_or(4)).unwrap_or(4);
    if should_run_windowed(args) {
        let base_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(12 * 3600);
        return run_win_gui(Some(1000), move |w, h, tick| {
            let secs = base_secs.wrapping_add(tick as u64);
            let hh = ((secs / 3600) % 24) as u32;
            let mm = ((secs / 60) % 60) as u32;
            let ss = (secs % 60) as u32;
            let mut clock =
                viewers::Mclock::new(&[("UTC", 0), ("EST", -5), ("CET", 1), ("JST", 9)], hh, mm, ss);
            clock.zones_truncate(zones);
            clock.render(w, h)
        });
    }
    let mut clock = viewers::Mclock::new(&[("UTC", 0), ("EST", -5), ("CET", 1), ("JST", 9)], 12, 0, 0);
    clock.zones_truncate(zones);
    write_output(args, stdout, &codec::encode(&clock.render(260, 40 + zones as u32 * 36), Format::Ppm))
}

fn lens_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    let zoom = flag_value(args, "-z").and_then(|value| value.parse().ok()).unwrap_or(4);
    let mut lens = viewers::Lens::new(zoom);
    lens.track((image.width / 2) as i32, (image.height / 2) as i32);
    write_output(args, stdout, &codec::encode(&lens.magnify(&image), Format::Ppm))
}

fn stats_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let stat = viewers::SysStat::parse(&text)?;
    let swap = viewers::SwapStat::parse(&text).unwrap_or(viewers::SwapStat { used: 0, total: 1 });
    if let Some(path) = flag_value(args, "-o") {
        std::fs::write(path, codec::encode(&viewers::stats_image(&stat, &swap, 320, 140), Format::Ppm)).map_err(|err| err.to_string())
    } else {
        let _ = writeln!(stdout, "cpus {} busy {:.0}% swap {:.0}%", stat.cpus.len(), stat.aggregate_busy() * 100.0, swap.fraction() * 100.0);
        Ok(())
    }
}

fn winwatch_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let watch = viewers::WinWatch::parse(&text);
    if let Some(path) = flag_value(args, "-o") {
        std::fs::write(path, codec::encode(&watch.render(200, 120, None), Format::Ppm)).map_err(|err| err.to_string())
    } else {
        for (id, label) in &watch.labels {
            let _ = writeln!(stdout, "{id} {label}");
        }
        Ok(())
    }
}

fn faces_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let faces = viewers::Faces::parse(&text);
    write_output(args, stdout, &codec::encode(&faces.render(240, 160), Format::Ppm))
}

fn screenlock_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let lock = viewers::ScreenLock::new(flag_value(args, "-p").unwrap_or("secret"));
    write_output(args, stdout, &codec::encode(&lock.render(320, 200), Format::Ppm))
}

fn kbmap_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let map = viewers::Keymap::parse(&text)?;
    if let Some(code) = flag_value(args, "-k") {
        let code = u32::from_str_radix(code.trim_start_matches("0x"), 16).map_err(|_| "bad code")?;
        if let Some(ch) = map.translate(code) {
            let _ = writeln!(stdout, "{ch}");
        }
    } else {
        let _ = write!(stdout, "{}", map.dump());
    }
    Ok(())
}

fn awd_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let count = flag_value(args, "-n").and_then(|value| value.parse().ok()).unwrap_or(4);
    let screen = viewers::Rect { x: 0, y: 0, w: 800, h: 600 };
    write_output(args, stdout, &codec::encode(&viewers::awd_image(screen, count, 300, 220), Format::Ppm))
}

fn gview_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    let mut view = viewers::GView::open(image);
    if let Some(zoom) = flag_value(args, "-z").and_then(|value| value.parse::<i32>().ok()) {
        view.zoom_by(zoom - 100);
    }
    write_output(args, stdout, &codec::encode(&view.render(320, 240), Format::Ppm))
}

fn graph_tool(tool: &str, args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let mut graph = viewers::Graph::parse(&text)?;
    if tool == "plot" && graph.plot.series.is_empty() {
        graph.plot.series.push(viewers::Graph::function("sin", 0.0, std::f64::consts::TAU * 2.0, 128)?);
    }
    if let Some(path) = flag_value(args, "-o") {
        std::fs::write(path, codec::encode(&graph.plot.render(400, 260), Format::Ppm)).map_err(|err| err.to_string())
    } else {
        let _ = writeln!(stdout, "series {} points {}", graph.plot.series.len(), graph.plot.series.iter().map(|series| series.points.len()).sum::<usize>());
        Ok(())
    }
}

fn astro_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin).unwrap_or_default();
    let day = flag_value(args, "-d").and_then(|value| value.parse().ok()).or_else(|| text.trim().parse().ok()).unwrap_or(0.0);
    if let Some(path) = flag_value(args, "-o") {
        std::fs::write(path, codec::encode(&viewers::astro_image(day, 400, 220), Format::Ppm)).map_err(|err| err.to_string())
    } else {
        for body in viewers::ephemeris(day) {
            let _ = writeln!(stdout, "{}\t{:.2}\t{:.2}", body.name, body.ra, body.dec);
        }
        Ok(())
    }
}

fn map_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let projection = match flag_value(args, "-p").unwrap_or("equirectangular") {
        "mercator" => viewers::Projection::Mercator,
        "orthographic" => viewers::Projection::Orthographic,
        _ => viewers::Projection::Equirectangular,
    };
    write_output(args, stdout, &codec::encode(&viewers::map_image(projection, 400, 240), Format::Ppm))
}

fn abaco_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let html = read_text(args, stdin)?;
    let width = flag_value(args, "-w").and_then(|value| value.parse().ok()).unwrap_or(400u32);
    let document = viewers::layout_html(&html, width);
    if let Some(path) = flag_value(args, "-o") {
        std::fs::write(path, codec::encode(&document.render(width, document.height().max(40) as u32), Format::Ppm)).map_err(|err| err.to_string())
    } else {
        for text_box in &document.boxes {
            let _ = writeln!(stdout, "{}", text_box.text);
        }
        Ok(())
    }
}

fn image_or_summary(
    name: &str,
    args: &[String],
    stdout: &mut dyn Write,
    render: impl Fn(u32, u32) -> Image,
) -> Result<(), String> {
    let width = flag_value(args, "-w").and_then(|value| value.parse().ok()).unwrap_or(400);
    let height = flag_value(args, "-h").and_then(|value| value.parse().ok()).unwrap_or(240);
    if let Some(path) = flag_value(args, "-o") {
        std::fs::write(path, codec::encode(&render(width, height), Format::Ppm)).map_err(|err| err.to_string())
    } else {
        let _ = writeln!(stdout, "{name}: try -o out.ppm");
        Ok(())
    }
}

fn vncs_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let width = flag_value(args, "-w").and_then(|value| value.parse().ok()).unwrap_or(64);
    let height = flag_value(args, "-h").and_then(|value| value.parse().ok()).unwrap_or(48);
    let mut framebuffer = Image::filled(width, height, Rgba::new(30, 40, 70));
    for y in 0..height {
        for x in 0..width {
            framebuffer.set(x, y, Rgba::new((x * 4) as u8, (y * 5) as u8, 90));
        }
    }
    framebuffer.text(4, 4, "R9 VNC", 2, Rgba::WHITE);
    let mut server = crate::vnc::Server::new(framebuffer, "r9 vncs");
    let hello = server.hello();
    stdout.write_all(&hello).map_err(|err| err.to_string())?;
    let mut input = io::stdin().lock();
    let mut buffer = [0u8; 4096];
    loop {
        let read = input.read(&mut buffer).map_err(|err| err.to_string())?;
        if read == 0 {
            break;
        }
        let replies = server.receive(&buffer[..read])?;
        stdout.write_all(&replies).map_err(|err| err.to_string())?;
        stdout.flush().map_err(|err| err.to_string())?;
    }
    Ok(())
}

fn vncv_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let mut client = crate::vnc::Client::new();
    stdout.write_all(&client.start()).map_err(|err| err.to_string())?;
    stdout.flush().map_err(|err| err.to_string())?;
    let mut buffer = [0u8; 4096];
    loop {
        let read = stdin.read(&mut buffer).map_err(|err| err.to_string())?;
        if read == 0 {
            break;
        }
        let replies = client.receive(&buffer[..read])?;
        if !replies.is_empty() {
            stdout.write_all(&replies).map_err(|err| err.to_string())?;
            stdout.flush().map_err(|err| err.to_string())?;
        }
        if client.stage == crate::vnc::HandshakeStage::Ready {
            let request = client.request_update(false);
            stdout.write_all(&request).map_err(|err| err.to_string())?;
            stdout.flush().map_err(|err| err.to_string())?;
            break;
        }
    }
    if let Some(framebuffer) = &client.framebuffer {
        write_output(args, stdout, &codec::encode(framebuffer, Format::Ppm))?;
    }
    Ok(())
}

fn should_run_windowed(args: &[String]) -> bool {
    flag_value(args, "-o").is_none() && std::path::Path::new("/dev/winname").exists()
}

fn center_on_canvas(src: &Image, w: u32, h: u32, bg: Rgba) -> Image {
    let mut out = Image::filled(w.max(1), h.max(1), bg);
    let ox = (w.saturating_sub(src.width)) / 2;
    let oy = (h.saturating_sub(src.height)) / 2;
    for y in 0..src.height.min(h) {
        for x in 0..src.width.min(w) {
            out.set(ox + x, oy + y, src.pixel(x, y));
        }
    }
    out
}

fn run_win_gui(
    tick_ms: Option<u64>,
    mut render: impl FnMut(u32, u32, u32) -> Image,
) -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::{BUTTON_3, Keyboardctl, MouseEvent, Mousectl};
    use std::sync::mpsc;
    use std::time::Duration;

    enum Ev {
        Mouse(MouseEvent),
        Key(char),
        Tick,
    }

    let mut display = Display::<FsDrawTransport>::connect().map_err(|e| format!("draw: {e}"))?;
    let mut tick = 0u32;

    let mut paint = |display: &mut Display<FsDrawTransport>, tick: u32| -> Result<(), String> {
        let r = display.screen_rect();
        if r.dx() <= 0 || r.dy() <= 0 {
            return Ok(());
        }
        let img = render(r.dx() as u32, r.dy() as u32, tick);
        display.screen.load_pixels(r, &img.wire_rgba(), 4).map_err(|e| e.to_string())?;
        display.flush().map_err(|e| e.to_string())
    };
    paint(&mut display, tick)?;

    let (tx, rx) = mpsc::channel();
    let mtx = tx.clone();
    let _ = std::thread::Builder::new().name("guitools-mouse".into()).spawn(move || {
        if let Ok(mut mouse) = Mousectl::open() {
            while let Ok(ev) = mouse.read() {
                if mtx.send(Ev::Mouse(ev)).is_err() {
                    break;
                }
            }
        }
    });
    let ktx = tx.clone();
    let _ = std::thread::Builder::new().name("guitools-kbd".into()).spawn(move || {
        if let Ok(mut kbd) = Keyboardctl::open() {
            while let Ok(ch) = kbd.read_rune() {
                if ktx.send(Ev::Key(ch)).is_err() {
                    break;
                }
            }
        }
    });
    if let Some(ms) = tick_ms {
        let ttx = tx.clone();
        let _ = std::thread::Builder::new().name("guitools-tick".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_millis(ms));
            if ttx.send(Ev::Tick).is_err() {
                break;
            }
        });
    }
    drop(tx);

    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        let mut dirty = false;
        for ev in batch {
            match ev {
                Ev::Key('q' | 'Q' | '\x1b' | '\u{03}' | '\u{04}') => return Ok(()),
                Ev::Key(_) => {}
                Ev::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                    dirty = true;
                }
                Ev::Mouse(m) if (m.buttons & BUTTON_3) != 0 => return Ok(()),
                Ev::Mouse(_) => {}
                Ev::Tick => {
                    tick = tick.wrapping_add(1);
                    dirty = true;
                }
            }
        }
        if dirty {
            paint(&mut display, tick)?;
        }
    }
    Ok(())
}
