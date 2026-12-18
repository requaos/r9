//! `bar`: a 9front-style desktop status bar.  The pure core (CLI parsing,
//! status formatting, placement geometry and RGBA rendering) is separated
//! from the live `r9-draw` event loop in `main.rs`.

#![forbid(unsafe_code)]

use r9_draw::Rectangle;

pub const USAGE: &str =
    "usage: bar [-b] [-p tl|tr|bl|br|t|b] [-d fmt] [-s sep] [-w width] [--once]";
pub const BACKGROUND_RGBA: [u8; 4] = [16, 18, 24, 255];
pub const FOREGROUND_RGBA: [u8; 4] = [232, 236, 244, 255];
pub const DEFAULT_DATE_FORMAT: &str = "%Y-%m-%d %H:%M:%S";
pub const DEFAULT_SEPARATOR: &str = " | ";
pub const DEFAULT_BAR_HEIGHT: i32 = 20;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Placement {
    Tl,
    Tr,
    Bl,
    Br,
    Top,
    Bottom,
}

impl Placement {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "tl" => Ok(Self::Tl),
            "tr" => Ok(Self::Tr),
            "bl" => Ok(Self::Bl),
            "br" => Ok(Self::Br),
            "t" => Ok(Self::Top),
            "b" => Ok(Self::Bottom),
            other => Err(format!("bar: bad placement {other:?}")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    pub placement: Placement,
    pub bottom_bar: bool,
    pub date_format: String,
    pub separator: String,
    pub width: Option<i32>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            placement: Placement::Br,
            bottom_bar: false,
            date_format: DEFAULT_DATE_FORMAT.into(),
            separator: DEFAULT_SEPARATOR.into(),
            width: None,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StatusModel {
    pub sysname: String,
    pub time_secs: u64,
    pub load_pct: Option<u32>,
    pub ram_pct: Option<u32>,
    pub swap_pct: Option<u32>,
    pub std_in_line: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SysstatSample {
    pub cpus: u32,
    pub load_milli: u64,
    pub counters_total: u64,
}

impl SysstatSample {
    pub fn load_percent(&self) -> u32 {
        if self.cpus == 0 {
            return 0;
        }
        let percent = self.load_milli.saturating_mul(100) / (1000 * self.cpus as u64);
        percent.min(100) as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapUsage {
    pub ram_pct: u32,
    pub swap_pct: u32,
}

pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-b" => {
                options.bottom_bar = true;
                options.placement = Placement::Bottom;
            }
            "-p" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| USAGE.to_string())?;
                options.placement = Placement::parse(value)?;
            }
            "-d" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| USAGE.to_string())?;
                options.date_format = value.clone();
            }
            "-s" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| USAGE.to_string())?;
                options.separator = value.clone();
            }
            "-w" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| USAGE.to_string())?;
                let width: i32 = value
                    .parse()
                    .map_err(|_| format!("bar: bad width {value:?}"))?;
                if width <= 0 {
                    return Err(format!("bar: bad width {value:?}"));
                }
                options.width = Some(width);
            }
            other => return Err(format!("bar: unknown argument {other:?}\n{USAGE}")),
        }
        i += 1;
    }
    Ok(options)
}

pub fn format_date(secs: u64, fmt: &str) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (year, month, day) = civil_from_days(days);
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let weekday = (days + 4).rem_euclid(7) as usize;
    let mut out = String::new();
    let mut chars = fmt.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let Some(spec) = chars.next() else {
            out.push('%');
            break;
        };
        match spec {
            '%' => out.push('%'),
            'Y' => out.push_str(&format!("{year:04}")),
            'm' => out.push_str(&format!("{month:02}")),
            'd' => out.push_str(&format!("{day:02}")),
            'H' => out.push_str(&format!("{hour:02}")),
            'M' => out.push_str(&format!("{minute:02}")),
            'S' => out.push_str(&format!("{second:02}")),
            'a' => out.push_str(WEEKDAYS[weekday]),
            'b' => out.push_str(MONTHS[(month as usize).saturating_sub(1).min(11)]),
            other => out.push(other),
        }
    }
    out
}

// Howard Hinnant's civil_from_days, epoch 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = year + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

pub fn parse_sysstat(text: &str) -> Option<SysstatSample> {
    let mut sample = SysstatSample::default();
    for line in text.lines() {
        let fields: Vec<u64> = line
            .split_whitespace()
            .filter_map(|field| field.parse::<u64>().ok())
            .collect();
        if fields.len() < 10 {
            continue;
        }
        sample.cpus += 1;
        sample.load_milli = sample.load_milli.saturating_add(fields[7]);
        sample.counters_total = sample.counters_total.saturating_add(
            fields[1]
                .saturating_add(fields[2])
                .saturating_add(fields[3])
                .saturating_add(fields[4])
                .saturating_add(fields[6]),
        );
    }
    (sample.cpus > 0).then_some(sample)
}

pub fn sysstat_load_delta(prev: &SysstatSample, curr: &SysstatSample) -> Option<u32> {
    (curr.counters_total > prev.counters_total).then(|| curr.load_percent())
}

pub fn parse_swap(text: &str) -> Option<SwapUsage> {
    let mut ram_pct = None;
    let mut swap_pct = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(ratio) = parts.next() else { continue };
        let Some(kind) = parts.next() else { continue };
        if kind != "user" && kind != "swap" {
            continue;
        }
        let mut numbers = ratio.split('/');
        let Some(used) = numbers.next().and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        let Some(total) = numbers.next().and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        let pct = if total == 0 {
            0
        } else {
            (used.saturating_mul(100) / total).min(100) as u32
        };
        if kind == "user" {
            ram_pct = Some(pct);
        } else {
            swap_pct = Some(pct);
        }
    }
    match (ram_pct, swap_pct) {
        (None, None) => None,
        (ram, swap) => Some(SwapUsage {
            ram_pct: ram.unwrap_or(0),
            swap_pct: swap.unwrap_or(0),
        }),
    }
}

pub fn format_line(model: &StatusModel, options: &Options) -> String {
    let mut segments = Vec::new();
    if !options.date_format.is_empty() {
        segments.push(format_date(model.time_secs, &options.date_format));
    }
    let sysname = model.sysname.trim();
    if !sysname.is_empty() {
        segments.push(sysname.to_string());
    }
    if let Some(load) = model.load_pct {
        segments.push(format!("cpu {load}%"));
    }
    if let Some(ram) = model.ram_pct {
        segments.push(format!("ram {ram}%"));
    }
    if let Some(swap) = model.swap_pct {
        segments.push(format!("swap {swap}%"));
    }
    if let Some(custom) = &model.std_in_line {
        let custom = custom.trim();
        if !custom.is_empty() {
            segments.push(custom.to_string());
        }
    }
    segments.join(&options.separator)
}

pub fn placement_rect(
    placement: Placement,
    screen: Rectangle,
    bar_width: i32,
    bar_height: i32,
) -> Rectangle {
    let screen = screen.canon();
    let sw = screen.dx();
    let sh = screen.dy();
    let height = bar_height.clamp(1, sh.max(1));
    match placement {
        Placement::Tl | Placement::Tr | Placement::Bl | Placement::Br => {
            let width = bar_width.clamp(1, sw.max(1));
            let x0 = match placement {
                Placement::Tl | Placement::Bl => screen.min.x,
                _ => screen.max.x - width,
            };
            let y0 = match placement {
                Placement::Tl | Placement::Tr => screen.min.y,
                _ => screen.max.y - height,
            };
            Rectangle::from_coords(x0, y0, x0 + width, y0 + height)
        }
        Placement::Top => {
            Rectangle::from_coords(screen.min.x, screen.min.y, screen.max.x, screen.min.y + height)
        }
        Placement::Bottom => {
            Rectangle::from_coords(screen.min.x, screen.max.y - height, screen.max.x, screen.max.y)
        }
    }
}

pub fn bar_rect(
    options: &Options,
    screen: Rectangle,
    content_width: i32,
    bar_height: i32,
) -> Rectangle {
    let width = options.width.unwrap_or(content_width.max(1));
    if options.bottom_bar {
        placement_rect(Placement::Bottom, screen, width, bar_height)
    } else {
        placement_rect(options.placement, screen, width, bar_height)
    }
}

pub fn render_bar(text: &str, width: i32, height: i32) -> Vec<u8> {
    if width <= 0 || height <= 0 {
        return Vec::new();
    }
    let w = width as usize;
    let h = height as usize;
    let mut pixels = vec![0u8; w * h * 4];
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.copy_from_slice(&BACKGROUND_RGBA);
    }
    let scale = if height >= 28 { 2 } else { 1 };
    let glyph_h = 7 * scale;
    let cell_w = 6 * scale;
    let top = ((height - glyph_h) / 2).max(0);
    for (index, ch) in text.chars().enumerate() {
        let x0 = 3 + index as i32 * cell_w;
        if x0 >= width {
            break;
        }
        let rows = glyph(ch);
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    let y = top + row as i32 * scale + sy;
                    if y < 0 || y >= height {
                        continue;
                    }
                    for sx in 0..scale {
                        let x = x0 + col * scale + sx;
                        if x < 0 || x >= width {
                            continue;
                        }
                        let off = ((y as usize) * w + x as usize) * 4;
                        pixels[off..off + 4].copy_from_slice(&FOREGROUND_RGBA);
                    }
                }
            }
        }
    }
    pixels
}

impl StatusModel {
    pub fn set_stdin_line(&mut self, line: &str) {
        let trimmed = line.trim();
        self.std_in_line = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }

    pub fn apply_sysstat(&mut self, text: &str) {
        if let Some(sample) = parse_sysstat(text) {
            self.load_pct = Some(sample.load_percent());
        }
    }

    pub fn apply_swap(&mut self, text: &str) {
        if let Some(usage) = parse_swap(text) {
            self.ram_pct = Some(usage.ram_pct);
            self.swap_pct = Some(usage.swap_pct);
        }
    }

    pub fn set_sysname(&mut self, name: &str) {
        self.sysname = name.trim().to_string();
    }
}

fn glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '%' => [0b11000, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b00011],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        '>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        '*' => [0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000],
        '?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b00000, 0b00100],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        '@' => [0b01110, 0b10001, 0b10111, 0b10101, 0b10111, 0b10000, 0b01110],
        '"' => [0b01010, 0b01010, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        '\'' => [0b00100, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        ';' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b01000],
        ' ' => [0; 7],
        _ => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
    }
}
