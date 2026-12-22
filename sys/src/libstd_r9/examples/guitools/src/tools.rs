//! Command-line front ends for the image codecs and GUI tools.

use std::io::{self, Read, Write};

use crate::canvas::Draw;
use crate::codec::{self, Format};
use crate::pixel::{Image, Rgba};
use crate::theme::Theme;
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
            crate::jpgtools::show_tool(tool, args, stdin, stdout, stderr)
        }
        "topng" => crate::jpgtools::topng(args, stdin, stdout),
        "toppm" => crate::jpgtools::toppm(args, stdin, stdout),
        "togif" => crate::jpgtools::togif(args, stdin, stdout),
        "toico" => crate::jpgtools::toico(args, stdin, stdout),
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
        "awd" => awd_tool(args),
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

const VALUE_FLAGS: &[&str] = &[
    "-o", "-w", "-h", "-f", "-b", "-c", "-s", "-g", "-z", "-p", "-k", "-n", "-d", "-q", "-S", "-T",
];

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
    if should_run_windowed(args) {
        return run_vt_window(args);
    }
    let cols = flag_value(args, "-s").and_then(|value| value.split_once('x')).map_or(80, |(cols, _)| cols.parse().unwrap_or(80));
    let rows = flag_value(args, "-s").and_then(|value| value.split_once('x')).map_or(24, |(_, rows)| rows.parse().unwrap_or(24));
    let text = read_text(args, stdin)?;
    let mut terminal = crate::vt::Terminal::new(cols, rows);
    terminal.feed_str(&text);
    if let Some(path) = flag_value(args, "-o") {
        let theme = Theme::active();
        std::fs::write(
            path,
            codec::encode(&crate::vt::render_with_theme(&terminal, &theme), Format::Ppm),
        )
        .map_err(|err| err.to_string())
    } else {
        let _ = writeln!(stdout, "{}", terminal.text());
        Ok(())
    }
}

fn page_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    if should_run_windowed(args) {
        return run_page_window(args);
    }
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
    let theme = Theme::active();
    write_output(args, stdout, &codec::encode(&viewer.render_with_theme(500, 400, &theme), Format::Ppm))
}

fn clock_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let explicit_h = flag_value(args, "-h").and_then(|value| value.parse().ok());
    let explicit_m = flag_value(args, "-m").and_then(|value| value.parse().ok());
    let explicit_s = flag_value(args, "-s").and_then(|value| value.parse().ok());
    if should_run_windowed(args) {
        ensure_initial_square_window();
        let theme = Theme::active();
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
            let dial = viewers::clock_image_with_theme(hh, mm, ss, side, &theme);
            center_on_canvas(&dial, w, h, theme.bg)
        });
    }
    let hour = explicit_h.unwrap_or(12);
    let minute = explicit_m.unwrap_or(0);
    let second = explicit_s.unwrap_or(0);
    let theme = Theme::active();
    write_output(
        args,
        stdout,
        &codec::encode(
            &viewers::clock_image_with_theme(hour, minute, second, 200, &theme),
            Format::Ppm,
        ),
    )
}

fn mclock_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let zones = flag_value(args, "-z").map(|value| value.parse().unwrap_or(4)).unwrap_or(4);
    if should_run_windowed(args) {
        let theme = Theme::active();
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
            clock.render_with_theme(w, h, &theme)
        });
    }
    let mut clock = viewers::Mclock::new(&[("UTC", 0), ("EST", -5), ("CET", 1), ("JST", 9)], 12, 0, 0);
    clock.zones_truncate(zones);
    let theme = Theme::active();
    write_output(
        args,
        stdout,
        &codec::encode(&clock.render_with_theme(260, 40 + zones as u32 * 36, &theme), Format::Ppm),
    )
}

fn lens_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let zoom = flag_value(args, "-z").and_then(|value| value.parse().ok()).unwrap_or(4);
    if should_run_windowed(args) {
        return run_lens_window(args, zoom);
    }
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    let mut lens = viewers::Lens::new(zoom);
    lens.track((image.width / 2) as i32, (image.height / 2) as i32);
    write_output(args, stdout, &codec::encode(&lens.magnify(&image), Format::Ppm))
}

fn stats_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let flags = viewers::StatsFlags::parse_args(args)?;
    if should_run_windowed(args) {
        return run_stats_window(flags);
    }
    let text = read_text(args, stdin)?;
    let sys_text: String = text
        .lines()
        .filter(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            fields.len() >= 10
                && fields.iter().take(10).all(|field| field.parse::<u64>().is_ok())
        })
        .collect::<Vec<_>>()
        .join("\n");
    let stat = viewers::SysStat::parse(&sys_text)?;
    let swap = viewers::SwapStat::parse(&text)
        .unwrap_or(viewers::SwapStat { used: 0, total: 1, ..Default::default() });
    if let Some(path) = flag_value(args, "-o") {
        let theme = Theme::active();
        std::fs::write(
            path,
            codec::encode(
                &viewers::stats_image_with_theme(&stat, &swap, 320, 140, &theme),
                Format::Ppm,
            ),
        )
        .map_err(|err| err.to_string())
    } else {
        let _ = writeln!(stdout, "cpus {} busy {:.0}% swap {:.0}%", stat.cpus.len(), stat.aggregate_busy() * 100.0, swap.fraction() * 100.0);
        Ok(())
    }
}

fn winwatch_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    if should_run_windowed(args) {
        return run_winwatch_window();
    }
    let text = read_text(args, stdin)?;
    let watch = viewers::WinWatch::parse(&text);
    if let Some(path) = flag_value(args, "-o") {
        let theme = Theme::active();
        std::fs::write(
            path,
            codec::encode(&watch.render_with_theme(200, 120, None, &theme), Format::Ppm),
        )
        .map_err(|err| err.to_string())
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
    let theme = Theme::active();
    write_output(args, stdout, &codec::encode(&faces.render_with_theme(240, 160, &theme), Format::Ppm))
}

fn screenlock_tool(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let lock = viewers::ScreenLock::new(flag_value(args, "-p").unwrap_or("secret"));
    let theme = Theme::active();
    write_output(args, stdout, &codec::encode(&lock.render_with_theme(320, 200, &theme), Format::Ppm))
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

fn awd_tool(args: &[String]) -> Result<(), String> {
    let dir = std::env::current_dir().map_err(|err| err.to_string())?;
    let label = args.first().map(String::as_str);
    crate::awd::awd(std::path::Path::new(crate::awd::ACME_CTL), &dir.to_string_lossy(), label)
        .map_err(|err| err.to_string())
}

fn gview_tool(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = read_input(args, stdin)?;
    let image = decode_any(&data)?;
    let mut view = viewers::GView::open(image);
    if let Some(zoom) = flag_value(args, "-z").and_then(|value| value.parse::<i32>().ok()) {
        view.zoom_by(zoom - 100);
    }
    let theme = Theme::active();
    write_output(args, stdout, &codec::encode(&view.render_with_theme(320, 240, &theme), Format::Ppm))
}

fn graph_tool(tool: &str, args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = read_text(args, stdin)?;
    let mut graph = viewers::Graph::parse(&text)?;
    if tool == "plot" && graph.plot.series.is_empty() {
        graph.plot.series.push(viewers::Graph::function("sin", 0.0, std::f64::consts::TAU * 2.0, 128)?);
    }
    if let Some(path) = flag_value(args, "-o") {
        let theme = Theme::active();
        std::fs::write(
            path,
            codec::encode(&graph.plot.render_with_theme(400, 260, &theme), Format::Ppm),
        )
        .map_err(|err| err.to_string())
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

fn ensure_initial_square_window() {
    let Ok(mut wctl) = std::fs::File::open("/dev/wctl") else {
        return;
    };
    let mut buf = [0u8; 128];
    let Ok(n) = std::io::Read::read(&mut wctl, &mut buf) else {
        return;
    };
    let text = String::from_utf8_lossy(&buf[..n]);
    let mut nums = text.split_whitespace().filter_map(|t| t.parse::<i32>().ok());
    let (Some(x0), Some(y0), Some(x1), Some(y1)) =
        (nums.next(), nums.next(), nums.next(), nums.next())
    else {
        return;
    };
    let w = x1 - x0;
    let h = y1 - y0;
    if w <= 0 || h <= 0 || (w - h).abs() <= 2 {
        return;
    }
    let side = w.min(h).clamp(88, 220);
    if let Ok(mut wctl) = std::fs::OpenOptions::new().write(true).open("/dev/wctl") {
        let command = format!("resize -r {} {} {} {}\n", x0, y0, x0 + side, y0 + side);
        let _ = std::io::Write::write_all(&mut wctl, command.as_bytes());
    }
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
        display.screen.load_rgba(r, &img.wire_rgba()).map_err(|e| e.to_string())?;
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

enum GuiEvent {
    Mouse(r9_draw::input::MouseEvent),
    Key(char),
    Tick,
    Output(Vec<u8>),
}

fn spawn_gui_inputs(tx: std::sync::mpsc::Sender<GuiEvent>) {
    use r9_draw::input::{Keyboardctl, Mousectl};
    let mouse_tx = tx.clone();
    let _ = std::thread::Builder::new().name("guitools-mouse".into()).spawn(move || {
        if let Ok(mut mouse) = Mousectl::open() {
            while let Ok(event) = mouse.read() {
                if mouse_tx.send(GuiEvent::Mouse(event)).is_err() {
                    break;
                }
            }
        }
    });
    let key_tx = tx;
    let _ = std::thread::Builder::new().name("guitools-kbd".into()).spawn(move || {
        if let Ok(mut keyboard) = Keyboardctl::open() {
            while let Ok(ch) = keyboard.read_rune() {
                if key_tx.send(GuiEvent::Key(ch)).is_err() {
                    break;
                }
            }
        }
    });
}

fn spawn_tick(tx: std::sync::mpsc::Sender<GuiEvent>, ms: u64) {
    let _ = std::thread::Builder::new().name("guitools-tick".into()).spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        if tx.send(GuiEvent::Tick).is_err() {
            break;
        }
    });
}

fn paint_menu_hit(
    image: &mut Image,
    hit: &r9_draw::menu::MenuHit,
    menu: &r9_draw::menu::Menu,
    screen: r9_draw::geom::Rectangle,
) {
    use r9_draw::menu::MenuPaint;
    let rgb = |value: u32| Rgba::new((value >> 16) as u8, (value >> 8) as u8, value as u8);
    for op in hit.paint(menu, |text| crate::canvas::text_width(text, 2)) {
        match op {
            MenuPaint::Fill { r, rgb: c } => {
                let r = r.sub_pt(screen.min);
                image.fill_rect(r.min.x, r.min.y, r.dx(), r.dy(), rgb(c));
            }
            MenuPaint::Border { r, rgb: c, .. } => {
                let f = r.sub_pt(screen.min);
                image.fill_rect(f.min.x, f.min.y, f.dx(), 2, rgb(c));
                image.fill_rect(f.min.x, f.max.y - 2, f.dx(), 2, rgb(c));
                image.fill_rect(f.min.x, f.min.y, 2, f.dy(), rgb(c));
                image.fill_rect(f.max.x - 2, f.min.y, 2, f.dy(), rgb(c));
            }
            MenuPaint::Text { at, text, rgb: c } => {
                let at = at.sub(screen.min);
                image.text(at.x, at.y + 1, &text, 2, rgb(c));
            }
        }
    }
}

fn present_image(
    display: &mut r9_draw::display::Display<r9_draw::display::FsDrawTransport>,
    image: &Image,
) -> Result<(), String> {
    let rect = display.screen_rect();
    if rect.dx() <= 0 || rect.dy() <= 0 {
        return Ok(());
    }
    display.screen.load_rgba(rect, &image.wire_rgba()).map_err(|e| e.to_string())?;
    display.flush().map_err(|e| e.to_string())
}

fn read_live_file(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn read_live_ether() -> Option<viewers::EtherStat> {
    for path in ["#I/ether0/stats", "/net/ether0/stats", "/net/ether/stats"] {
        if let Some(text) = read_live_file(path)
            && let Ok(stat) = viewers::EtherStat::parse(&text)
        {
            return Some(stat);
        }
    }
    None
}

fn read_live_gpu() -> Option<viewers::GpuStat> {
    for path in ["/dev/gpu/v3d/stats", "#G/v3d/stats"] {
        if let Some(text) = read_live_file(path)
            && let Ok(stat) = viewers::GpuStat::parse(&text)
        {
            return Some(stat);
        }
    }
    None
}

fn sample_live_stats(history: &mut viewers::StatsHistory) {
    let sys = viewers::SysStat::parse(&read_live_file("/dev/sysstat").unwrap_or_default())
        .unwrap_or_default();
    let swap = viewers::SwapStat::parse(&read_live_file("/dev/swap").unwrap_or_default())
        .unwrap_or_default();
    let ether = read_live_ether();
    let gpu = read_live_gpu();
    history.observe_with_gpu(&sys, &swap, ether.as_ref(), gpu.as_ref(), 1.0);
}

fn paint_stats_window(
    display: &mut r9_draw::display::Display<r9_draw::display::FsDrawTransport>,
    history: &viewers::StatsHistory,
    open: &Option<r9_draw::menu::MenuHit>,
    menu: &r9_draw::menu::Menu,
) -> Result<(), String> {
    let rect = display.screen_rect();
    if rect.dx() <= 0 || rect.dy() <= 0 {
        return Ok(());
    }
    let mut image = history.render(rect.dx() as u32, rect.dy() as u32);
    if let Some(hit) = open {
        paint_menu_hit(&mut image, hit, menu, rect);
    }
    present_image(display, &image)
}

fn run_stats_window(flags: viewers::StatsFlags) -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::BUTTON_3;
    use r9_draw::menu::{Menu, MenuEvent, MenuHit};
    use std::sync::mpsc;

    let mut display = Display::<FsDrawTransport>::connect().map_err(|e| format!("draw: {e}"))?;
    let duration = flags.duration_secs;
    let mut history = viewers::StatsHistory::with_theme(flags, Theme::active());
    sample_live_stats(&mut history);
    let mut menu_cpu_count = history.cpu_count();
    let mut menu = Menu::new(&history.menu_items());
    let mut open: Option<MenuHit> = None;
    let mut ticks: u64 = 0;
    paint_stats_window(&mut display, &history, &open, &menu)?;

    let (tx, rx) = mpsc::channel::<GuiEvent>();
    spawn_gui_inputs(tx.clone());
    spawn_tick(tx.clone(), 1000);
    drop(tx);

    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        let mut dirty = false;
        let mut exit = false;
        for event in batch {
            match event {
                GuiEvent::Key('q' | 'Q' | '\x1b' | '\u{03}' | '\u{04}') => exit = true,
                GuiEvent::Key(ch) => {
                    match ch {
                        'l' => history.toggle_metric(viewers::Metric::Load),
                        'm' => history.toggle_metric(viewers::Metric::Mem),
                        'g' => history.toggle_metric(viewers::Metric::Gpu),
                        'p' => history.toggle_all_cpus(),
                        'w' => history.toggle_metric(viewers::Metric::Swap),
                        's' => history.toggle_metric(viewers::Metric::Syscall),
                        'i' => history.toggle_metric(viewers::Metric::Intr),
                        'f' => history.toggle_metric(viewers::Metric::Fault),
                        'e' => history.toggle_metric(viewers::Metric::Ether),
                        '0'..='9' => history.toggle_cpu((ch as u8 - b'0') as usize),
                        _ => {}
                    }
                    dirty = true;
                }
                GuiEvent::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                    dirty = true;
                }
                GuiEvent::Mouse(m) => {
                    if let Some(mut hit) = open.take() {
                        match hit.track(&mut menu, &m) {
                            MenuEvent::Tracking => open = Some(hit),
                            MenuEvent::Chosen(item) => {
                                if history.apply_dynamic_menu_item(item) {
                                    exit = true;
                                }
                                dirty = true;
                            }
                            MenuEvent::Cancelled => {}
                        }
                    } else if (m.buttons & BUTTON_3) != 0 {
                        if history.cpu_count() != menu_cpu_count {
                            menu_cpu_count = history.cpu_count();
                            menu = Menu::new(&history.menu_items());
                        }
                        let rect = display.screen_rect();
                        open = Some(MenuHit::start(
                            3,
                            &mut menu,
                            |text| crate::canvas::text_width(text, 2),
                            16,
                            &m,
                            rect,
                        ));
                        dirty = true;
                    }
                }
                GuiEvent::Tick => {
                    sample_live_stats(&mut history);
                    ticks = ticks.saturating_add(1);
                    if duration.is_some_and(|secs| ticks >= secs) {
                        exit = true;
                    }
                    dirty = true;
                }
                _ => {}
            }
        }
        if exit {
            break;
        }
        if dirty {
            paint_stats_window(&mut display, &history, &open, &menu)?;
        }
    }
    Ok(())
}

fn poll_wsys() -> viewers::WinWatch {
    let mut labels = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/dev/wsys") {
        let mut ids: Vec<u32> = entries
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok())
            .collect();
        ids.sort_unstable();
        for id in ids {
            if let Ok(label) = std::fs::read_to_string(format!("/dev/wsys/{id}/label")) {
                labels.push((id, label.trim().to_string()));
            }
        }
    }
    viewers::WinWatch { labels }
}

fn run_winwatch_window() -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::{BUTTON_1, BUTTON_3};
    use std::sync::mpsc;

    let theme = Theme::active();
    let mut display = Display::<FsDrawTransport>::connect().map_err(|e| format!("draw: {e}"))?;
    let mut watch = poll_wsys();
    let mut active: Option<u32> = None;
    let mut prev_buttons = 0i32;
    let mut dirty = true;
    let mut exit = false;
    let (tx, rx) = mpsc::channel::<GuiEvent>();
    spawn_gui_inputs(tx.clone());
    spawn_tick(tx.clone(), 500);
    drop(tx);

    while !exit {
        if dirty {
            let rect = display.screen_rect();
            if rect.dx() > 0 && rect.dy() > 0 {
                let image = watch.render_tiles_with_theme(
                    rect.dx() as u32,
                    rect.dy() as u32,
                    active,
                    &theme,
                );
                present_image(&mut display, &image)?;
            }
            dirty = false;
        }
        let Ok(first) = rx.recv() else { break };
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for event in batch {
            match event {
                GuiEvent::Key('q' | 'Q' | '\x1b' | '\u{03}' | '\u{04}') => exit = true,
                GuiEvent::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                    dirty = true;
                }
                GuiEvent::Mouse(m) => {
                    if (m.buttons & BUTTON_3) != 0 && (prev_buttons & BUTTON_3) == 0 {
                        exit = true;
                    }
                    if (m.buttons & BUTTON_1) != 0
                        && (prev_buttons & BUTTON_1) == 0
                        && let Some(id) = watch.hit_test(
                            m.xy.x,
                            m.xy.y,
                            display.screen_rect().dx().max(1) as u32,
                            display.screen_rect().dy().max(1) as u32,
                        )
                    {
                        let _ = std::fs::write(
                            viewers::WinWatch::wctl_path(id),
                            viewers::WinWatch::wctl_command(),
                        );
                        active = Some(id);
                        dirty = true;
                    }
                    prev_buttons = m.buttons;
                }
                GuiEvent::Tick => {
                    watch = poll_wsys();
                    dirty = true;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

const LENS_MENU: [&str; 4] = ["zoom", "grid", "freeze", "exit"];

fn lens_source(path: Option<&str>) -> Image {
    if let Some(path) = path
        && let Ok(data) = std::fs::read(path)
        && let Ok(image) = decode_any(&data)
    {
        return image;
    }
    if let Ok(data) = std::fs::read("/dev/screen")
        && let Ok(image) = decode_any(&data)
    {
        return image;
    }
    let mut image = Image::new(640, 480);
    for y in 0..480 {
        for x in 0..640 {
            image.set(x, y, Rgba::new((x / 3) as u8, (y / 2) as u8, ((x + y) / 5) as u8));
        }
    }
    image
}

fn render_lens_window(
    lens: &viewers::Lens,
    source: &Image,
    width: u32,
    height: u32,
    theme: &Theme,
) -> Image {
    let mut lens = lens.clone();
    lens.size = (width.max(1), height.max(1));
    let mut image = lens.magnify_with_grid(source, lens.grid);
    let status = format!(
        "lens z={} grid={} {}",
        lens.zoom,
        if lens.grid { "on" } else { "off" },
        if lens.frozen { "frozen" } else { "live" }
    );
    image.fill_rect(
        0,
        0,
        crate::canvas::text_width(&status, 1) + 8,
        11,
        theme.panel_bg,
    );
    image.text(4, 2, &status, 1, theme.fg);
    image.frame_rect(0, 0, width as i32, height as i32, 1, theme.accent);
    image
}

fn run_lens_window(args: &[String], zoom: u32) -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::BUTTON_3;
    use r9_draw::menu::{Menu, MenuEvent, MenuHit};
    use std::sync::mpsc;

    let path = operand(args).map(|path| path.to_string());
    let theme = Theme::active();
    let mut display = Display::<FsDrawTransport>::connect().map_err(|e| format!("draw: {e}"))?;
    let mut lens = viewers::Lens::new(zoom);
    let mut source = lens_source(path.as_deref());
    if path.is_some() {
        lens.track((source.width / 2) as i32, (source.height / 2) as i32);
    } else {
        let rect = display.screen_rect();
        lens.track(rect.min.x + rect.dx() / 2, rect.min.y + rect.dy() / 2);
    }
    let mut menu = Menu::new(&LENS_MENU);
    let mut open: Option<MenuHit> = None;
    let mut prev_buttons = 0i32;
    let mut dirty = true;
    let mut exit = false;
    let (tx, rx) = mpsc::channel::<GuiEvent>();
    spawn_gui_inputs(tx.clone());
    spawn_tick(tx.clone(), 250);
    drop(tx);

    while !exit {
        if dirty {
            let rect = display.screen_rect();
            if rect.dx() > 0 && rect.dy() > 0 {
                let mut image = render_lens_window(
                    &lens,
                    &source,
                    rect.dx() as u32,
                    rect.dy() as u32,
                    &theme,
                );
                if let Some(hit) = &open {
                    paint_menu_hit(&mut image, hit, &menu, rect);
                }
                present_image(&mut display, &image)?;
            }
            dirty = false;
        }
        let Ok(first) = rx.recv() else { break };
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for event in batch {
            match event {
                GuiEvent::Key('q' | 'Q' | '\x1b' | '\u{03}' | '\u{04}') => exit = true,
                GuiEvent::Key('+' | '=') => {
                    lens.zoom = (lens.zoom + 1).min(16);
                    dirty = true;
                }
                GuiEvent::Key('-') => {
                    lens.zoom = lens.zoom.saturating_sub(1).max(1);
                    dirty = true;
                }
                GuiEvent::Key(ch @ '1'..='9') => {
                    lens.zoom = ch.to_digit(10).unwrap_or(1).clamp(1, 16);
                    dirty = true;
                }
                GuiEvent::Key('g' | 'G') => {
                    lens.grid = !lens.grid;
                    dirty = true;
                }
                GuiEvent::Key('f' | 'F') => {
                    lens.frozen = !lens.frozen;
                    dirty = true;
                }
                GuiEvent::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                    dirty = true;
                }
                GuiEvent::Mouse(m) => {
                    if let Some(mut hit) = open.take() {
                        match hit.track(&mut menu, &m) {
                            MenuEvent::Tracking => open = Some(hit),
                            MenuEvent::Chosen(item) => {
                                match item {
                                    0 => lens.zoom = if lens.zoom >= 16 { 1 } else { lens.zoom + 1 },
                                    1 => lens.grid = !lens.grid,
                                    2 => lens.frozen = !lens.frozen,
                                    3 => exit = true,
                                    _ => {}
                                }
                                dirty = true;
                            }
                            MenuEvent::Cancelled => {}
                        }
                    } else if (m.buttons & BUTTON_3) != 0 && (prev_buttons & BUTTON_3) == 0 {
                        let rect = display.screen_rect();
                        open = Some(MenuHit::start(
                            3,
                            &mut menu,
                            |text| crate::canvas::text_width(text, 2),
                            16,
                            &m,
                            rect,
                        ));
                        dirty = true;
                    } else if !lens.frozen && !m.resized {
                        if lens.center != (m.xy.x, m.xy.y) {
                            lens.track(m.xy.x, m.xy.y);
                            dirty = true;
                        }
                    }
                    prev_buttons = m.buttons;
                }
                GuiEvent::Tick => {
                    if !lens.frozen && path.is_none() {
                        source = lens_source(None);
                        dirty = true;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

enum PageContent {
    Text(String),
    Image(Image),
}

struct LivePage {
    title: String,
    content: PageContent,
}

const PAGE_MENU: [&str; 6] = ["next", "prev", "zoom +", "zoom -", "fit", "exit"];

fn operands(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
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
        out.push(arg.as_str());
    }
    out
}

fn load_live_pages(args: &[String]) -> Vec<LivePage> {
    let mut pages = Vec::new();
    for path in operands(args) {
        let Ok(data) = std::fs::read(path) else { continue };
        if let Ok(image) = decode_any(&data) {
            let title = path.rsplit('/').next().unwrap_or(path).to_string();
            pages.push(LivePage { title, content: PageContent::Image(image) });
            continue;
        }
        let text = String::from_utf8_lossy(&data);
        for (index, body) in text.split('\u{c}').enumerate() {
            pages.push(LivePage {
                title: format!("{path} page {}", index + 1),
                content: PageContent::Text(body.to_string()),
            });
        }
    }
    if pages.is_empty() {
        pages.push(LivePage {
            title: "page".into(),
            content: PageContent::Text(String::new()),
        });
    }
    pages
}

fn render_live_page(
    page: &LivePage,
    index: usize,
    total: usize,
    zoom: u32,
    pan: (i32, i32),
    mode: viewers::PageMode,
    width: u32,
    height: u32,
    theme: &Theme,
) -> Image {
    let width = width.max(1);
    let height = height.max(1);
    let status_h = 16i32;
    match &page.content {
        PageContent::Text(body) => {
            let mut viewer = viewers::PageViewer::new(vec![viewers::Page {
                title: page.title.clone(),
                body: body.clone(),
            }]);
            viewer.zoom = zoom;
            viewer.pan = pan;
            viewer.mode = mode;
            let mut image = viewer.render_with_theme(width, height, theme);
            image.fill_rect(
                0,
                height as i32 - status_h,
                width as i32,
                status_h,
                theme.panel_bg,
            );
            image.text(
                8,
                height as i32 - 13,
                &format!("{}/{}  {}%  {:?}", index + 1, total, zoom, mode),
                1,
                theme.fg,
            );
            image
        }
        PageContent::Image(source) => {
            let mut image = Image::filled(width, height, theme.bg);
            let avail_w = (width as f32 - 16.0).max(1.0);
            let avail_h = (height as f32 - status_h as f32 - 24.0).max(1.0);
            let fit = (avail_w / source.width.max(1) as f32)
                .min(avail_h / source.height.max(1) as f32)
                .max(0.01);
            let scale = match mode {
                viewers::PageMode::Fit => fit,
                viewers::PageMode::Actual => 1.0,
                viewers::PageMode::Zoomed => fit * zoom as f32 / 100.0,
            };
            let draw_w = (source.width as f32 * scale).round().max(1.0);
            let draw_h = (source.height as f32 * scale).round().max(1.0);
            let ox = ((width as f32 - draw_w) / 2.0) as i32 + pan.0;
            let oy = 8 + ((height as f32 - status_h as f32 - 8.0 - draw_h) / 2.0) as i32 + pan.1;
            let bottom = height as i32 - status_h;
            for py in 0..bottom {
                let sy = ((py - oy) as f32 / scale).floor() as i32;
                if sy < 0 || sy >= source.height as i32 {
                    continue;
                }
                for px in 0..width as i32 {
                    let sx = ((px - ox) as f32 / scale).floor() as i32;
                    if sx < 0 || sx >= source.width as i32 {
                        continue;
                    }
                    image.set(px as u32, py as u32, source.pixel(sx as u32, sy as u32));
                }
            }
            image.text(6, 2, &page.title, 1, theme.fg);
            image.fill_rect(
                0,
                height as i32 - status_h,
                width as i32,
                status_h,
                theme.panel_bg,
            );
            image.text(
                8,
                height as i32 - 13,
                &format!("{}/{}  {}%  {:?}", index + 1, total, zoom, mode),
                1,
                theme.fg,
            );
            image
        }
    }
}

fn run_page_window(args: &[String]) -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::{BUTTON_1, BUTTON_3, SCROLL_DOWN, SCROLL_UP};
    use r9_draw::menu::{Menu, MenuEvent, MenuHit};
    use std::sync::mpsc;

    let pages = load_live_pages(args);
    let theme = Theme::active();
    let mut display = Display::<FsDrawTransport>::connect().map_err(|e| format!("draw: {e}"))?;
    let mut current = 0usize;
    let mut zoom = 100u32;
    let mut pan = (0i32, 0i32);
    let mut mode = viewers::PageMode::Fit;
    let mut menu = Menu::new(&PAGE_MENU);
    let mut open: Option<MenuHit> = None;
    let mut prev_buttons = 0i32;
    let mut last_mouse: Option<(i32, i32)> = None;
    let mut dirty = true;
    let mut exit = false;
    let (tx, rx) = mpsc::channel::<GuiEvent>();
    spawn_gui_inputs(tx);
    let next_page = |current: &mut usize, pan: &mut (i32, i32)| -> bool {
        if *current + 1 < pages.len() {
            *current += 1;
            *pan = (0, 0);
            true
        } else {
            false
        }
    };
    let prev_page = |current: &mut usize, pan: &mut (i32, i32)| -> bool {
        if *current > 0 {
            *current -= 1;
            *pan = (0, 0);
            true
        } else {
            false
        }
    };

    while !exit {
        if dirty {
            let rect = display.screen_rect();
            if rect.dx() > 0 && rect.dy() > 0 {
                let mut image = render_live_page(
                    &pages[current],
                    current,
                    pages.len(),
                    zoom,
                    pan,
                    mode,
                    rect.dx() as u32,
                    rect.dy() as u32,
                    &theme,
                );
                if let Some(hit) = &open {
                    paint_menu_hit(&mut image, hit, &menu, rect);
                }
                present_image(&mut display, &image)?;
            }
            dirty = false;
        }
        let Ok(first) = rx.recv() else { break };
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for event in batch {
            match event {
                GuiEvent::Key('q' | 'Q' | '\x1b' | '\u{03}' | '\u{04}') => exit = true,
                GuiEvent::Key(' ' | 'n' | 'N') => {
                    if next_page(&mut current, &mut pan) {
                        dirty = true;
                    }
                }
                GuiEvent::Key('b' | 'B' | 'p' | 'P') => {
                    if prev_page(&mut current, &mut pan) {
                        dirty = true;
                    }
                }
                GuiEvent::Key('+' | '=') => {
                    zoom = (zoom + 25).min(800);
                    mode = viewers::PageMode::Zoomed;
                    dirty = true;
                }
                GuiEvent::Key('-') => {
                    zoom = zoom.saturating_sub(25).max(25);
                    mode = if zoom == 100 {
                        viewers::PageMode::Actual
                    } else {
                        viewers::PageMode::Zoomed
                    };
                    dirty = true;
                }
                GuiEvent::Key('0' | 'f' | 'F') => {
                    zoom = 100;
                    mode = viewers::PageMode::Fit;
                    pan = (0, 0);
                    dirty = true;
                }
                GuiEvent::Key('h') => {
                    pan.0 += 20;
                    dirty = true;
                }
                GuiEvent::Key('l') => {
                    pan.0 -= 20;
                    dirty = true;
                }
                GuiEvent::Key('k') => {
                    pan.1 += 20;
                    dirty = true;
                }
                GuiEvent::Key('j') => {
                    pan.1 -= 20;
                    dirty = true;
                }
                GuiEvent::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                    dirty = true;
                }
                GuiEvent::Mouse(m) => {
                    if let Some(mut hit) = open.take() {
                        match hit.track(&mut menu, &m) {
                            MenuEvent::Tracking => open = Some(hit),
                            MenuEvent::Chosen(item) => {
                                match item {
                                    0 => {
                                        next_page(&mut current, &mut pan);
                                    }
                                    1 => {
                                        prev_page(&mut current, &mut pan);
                                    }
                                    2 => {
                                        zoom = (zoom + 25).min(800);
                                        mode = viewers::PageMode::Zoomed;
                                    }
                                    3 => {
                                        zoom = zoom.saturating_sub(25).max(25);
                                        mode = if zoom == 100 {
                                            viewers::PageMode::Actual
                                        } else {
                                            viewers::PageMode::Zoomed
                                        };
                                    }
                                    4 => {
                                        zoom = 100;
                                        mode = viewers::PageMode::Fit;
                                        pan = (0, 0);
                                    }
                                    5 => exit = true,
                                    _ => {}
                                }
                                dirty = true;
                            }
                            MenuEvent::Cancelled => {}
                        }
                    } else if (m.buttons & BUTTON_3) != 0 && (prev_buttons & BUTTON_3) == 0 {
                        let rect = display.screen_rect();
                        open = Some(MenuHit::start(
                            3,
                            &mut menu,
                            |text| crate::canvas::text_width(text, 2),
                            16,
                            &m,
                            rect,
                        ));
                        dirty = true;
                    } else {
                        let up = (m.buttons & SCROLL_UP) != 0;
                        let down = (m.buttons & SCROLL_DOWN) != 0;
                        if up && (prev_buttons & SCROLL_UP) == 0 {
                            zoom = (zoom + 25).min(800);
                            mode = viewers::PageMode::Zoomed;
                            dirty = true;
                        }
                        if down && (prev_buttons & SCROLL_DOWN) == 0 {
                            zoom = zoom.saturating_sub(25).max(25);
                            mode = if zoom == 100 {
                                viewers::PageMode::Actual
                            } else {
                                viewers::PageMode::Zoomed
                            };
                            dirty = true;
                        }
                        if (m.buttons & BUTTON_1) != 0 && (prev_buttons & BUTTON_1) != 0
                            && let Some((lx, ly)) = last_mouse
                        {
                            pan = (pan.0 + m.xy.x - lx, pan.1 + m.xy.y - ly);
                            dirty = true;
                        }
                        last_mouse = if (m.buttons & BUTTON_1) != 0 {
                            Some((m.xy.x, m.xy.y))
                        } else {
                            None
                        };
                        prev_buttons = m.buttons;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn render_vt_window(
    terminal: &crate::vt::Terminal,
    width: u32,
    height: u32,
    theme: &Theme,
) -> Image {
    let frame = crate::vt::render_with_theme(terminal, theme);
    center_on_canvas(&frame, width, height, theme.bg)
}

fn run_vt_window(args: &[String]) -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::BUTTON_3;
    use r9_draw::menu::{Menu, MenuEvent, MenuHit};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex, mpsc};

    let words = operands(args);
    let program = words
        .first()
        .map(|word| (*word).to_string())
        .unwrap_or_else(|| "/bin/rc".to_string());
    let rest: Vec<String> = words.iter().skip(1).map(|word| (*word).to_string()).collect();
    let mut child = Command::new(&program)
        .args(&rest)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("vt: cannot start {program}: {err}"))?;
    let child_stdin = Arc::new(Mutex::new(child.stdin.take()));
    let theme = Theme::active();
    let mut display = Display::<FsDrawTransport>::connect().map_err(|e| format!("draw: {e}"))?;
    let rect = display.screen_rect();
    let mut cols = ((rect.dx().max(1) / 8) as usize).max(1);
    let mut rows = ((rect.dy().max(1) / 14) as usize).max(1);
    let mut terminal = crate::vt::Terminal::new(cols, rows);
    let (tx, rx) = mpsc::channel::<GuiEvent>();
    spawn_gui_inputs(tx.clone());
    if let Some(stdout) = child.stdout.take() {
        let out_tx = tx.clone();
        let _ = std::thread::Builder::new().name("vt-out".into()).spawn(move || {
            let mut reader = stdout;
            let mut buffer = [0u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out_tx.send(GuiEvent::Output(buffer[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let err_tx = tx.clone();
        let _ = std::thread::Builder::new().name("vt-err".into()).spawn(move || {
            let mut reader = stderr;
            let mut buffer = [0u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if err_tx.send(GuiEvent::Output(buffer[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    drop(tx);
    let mut menu = Menu::new(&["exit"]);
    let mut open: Option<MenuHit> = None;
    let mut dirty = true;
    let mut exit = false;

    while !exit {
        if dirty {
            let rect = display.screen_rect();
            if rect.dx() > 0 && rect.dy() > 0 {
                let mut image =
                    render_vt_window(&terminal, rect.dx() as u32, rect.dy() as u32, &theme);
                if let Some(hit) = &open {
                    paint_menu_hit(&mut image, hit, &menu, rect);
                }
                present_image(&mut display, &image)?;
            }
            dirty = false;
        }
        let Ok(first) = rx.recv() else { break };
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for event in batch {
            match event {
                GuiEvent::Output(bytes) => {
                    if !bytes.is_empty() {
                        terminal.feed(&bytes);
                        dirty = true;
                    }
                }
                GuiEvent::Key(ch) => {
                    if let Ok(mut guard) = child_stdin.lock()
                        && let Some(writer) = guard.as_mut()
                    {
                        if ch == '\r' {
                            let _ = writer.write_all(b"\r");
                        } else {
                            let mut encoded = [0u8; 4];
                            let text = ch.encode_utf8(&mut encoded);
                            let _ = writer.write_all(text.as_bytes());
                        }
                        let _ = writer.flush();
                    }
                }
                GuiEvent::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                    let rect = display.screen_rect();
                    cols = ((rect.dx().max(1) / 8) as usize).max(1);
                    rows = ((rect.dy().max(1) / 14) as usize).max(1);
                    terminal.resize(cols, rows);
                    dirty = true;
                }
                GuiEvent::Mouse(m) => {
                    if let Some(mut hit) = open.take() {
                        match hit.track(&mut menu, &m) {
                            MenuEvent::Tracking => open = Some(hit),
                            MenuEvent::Chosen(_) => exit = true,
                            MenuEvent::Cancelled => {}
                        }
                    } else if (m.buttons & BUTTON_3) != 0 {
                        let rect = display.screen_rect();
                        open = Some(MenuHit::start(
                            3,
                            &mut menu,
                            |text| crate::canvas::text_width(text, 2),
                            16,
                            &m,
                            rect,
                        ));
                        dirty = true;
                    }
                }
                _ => {}
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(child_stdin);
    Ok(())
}
