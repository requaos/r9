//! Desktop accessories and viewers: clocks, magnifier, page and image
//! viewers, system statistics, window and mail watchers, screen lock,
//! keyboard maps, window placement, plotting and the HTML layout core.

use std::collections::{BTreeMap, VecDeque};

use crate::canvas::{Draw, text_width};
use crate::pixel::{Image, Rgba};
use crate::theme::{Theme, mix};

pub fn clock_image(hour: u32, minute: u32, second: u32, size: u32) -> Image {
    clock_image_with_theme(hour, minute, second, size, &Theme::default())
}

pub fn clock_image_with_theme(
    hour: u32,
    minute: u32,
    second: u32,
    size: u32,
    theme: &Theme,
) -> Image {
    let size = size.max(32);
    let mut image = Image::filled(size, size, theme.bg);
    let center = (size / 2) as i32;
    let radius = center - 4;
    image.circle(center, center, radius, 2, theme.fg);
    for tick in 0..12 {
        let angle = tick as f32 * 30.0_f32.to_radians();
        let inner = radius as f32 - if tick % 3 == 0 { 10.0 } else { 5.0 };
        image.line(
            center + (angle.sin() * inner) as i32,
            center - (angle.cos() * inner) as i32,
            center + (angle.sin() * radius as f32) as i32,
            center - (angle.cos() * radius as f32) as i32,
            theme.fg,
        );
    }
    let hand = |degrees: f32, length: f32| -> (i32, i32) {
        let angle = degrees.to_radians();
        (center + (angle.sin() * length) as i32, center - (angle.cos() * length) as i32)
    };
    let hour_angle = (hour % 12) as f32 * 30.0 + minute as f32 * 0.5;
    let (hx, hy) = hand(hour_angle, radius as f32 * 0.5);
    image.thick_line(center, center, hx, hy, 4, theme.fg);
    let (mx, my) = hand(minute as f32 * 6.0 + second as f32 * 0.1, radius as f32 * 0.75);
    image.thick_line(center, center, mx, my, 2, theme.fg);
    let (sx, sy) = hand(second as f32 * 6.0, radius as f32 * 0.85);
    image.line(center, center, sx, sy, theme.error);
    image.disc(center, center, 3, theme.fg);
    image
}

#[derive(Clone, Debug, Default)]
pub struct Mclock {
    pub zones: Vec<(String, i32)>,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Mclock {
    pub fn new(zones: &[(&str, i32)], hour: u32, minute: u32, second: u32) -> Self {
        Self {
            zones: zones.iter().map(|(name, offset)| ((*name).to_string(), *offset)).collect(),
            hour,
            minute,
            second,
        }
    }

    pub fn zones_truncate(&mut self, count: usize) {
        self.zones.truncate(count.max(1));
    }

    pub fn local_time(&self, offset_hours: i32) -> (u32, u32, u32) {
        let total = self.hour as i32 * 3600
            + self.minute as i32 * 60
            + self.second as i32
            + offset_hours * 3600;
        let total = total.rem_euclid(86_400);
        ((total / 3600) as u32, ((total / 60) % 60) as u32, (total % 60) as u32)
    }

    pub fn render(&self, width: u32, height: u32) -> Image {
        self.render_with_theme(width, height, &Theme::default())
    }

    pub fn render_with_theme(&self, width: u32, height: u32, theme: &Theme) -> Image {
        let mut image = Image::filled(width, height, theme.bg);
        let cell_h = (height as i32 / self.zones.len().max(1) as i32).max(28);
        for (index, (name, offset)) in self.zones.iter().enumerate() {
            let (hour, minute, second) = self.local_time(*offset);
            let y = 8 + index as i32 * cell_h;
            image.text(8, y, name, 1, theme.accent);
            image.text(8, y + 12, &format!("{hour:02}:{minute:02}:{second:02}"), 2, theme.fg);
            if y + cell_h < height as i32 {
                image.fill_rect(8, y + cell_h - 6, width as i32 - 16, 1, theme.panel_border);
            }
        }
        image
    }
}

#[derive(Clone, Debug)]
pub struct Lens {
    pub zoom: u32,
    pub center: (i32, i32),
    pub size: (u32, u32),
    pub grid: bool,
    pub frozen: bool,
}

impl Lens {
    pub fn new(zoom: u32) -> Self {
        Self { zoom: zoom.clamp(1, 16), center: (0, 0), size: (96, 96), grid: true, frozen: false }
    }

    pub fn track(&mut self, x: i32, y: i32) {
        self.center = (x, y);
    }

    /// Magnify `source` around the tracked point.
    pub fn magnify(&self, source: &Image) -> Image {
        self.magnify_with_grid(source, self.grid)
    }

    pub fn magnify_with_grid(&self, source: &Image, grid: bool) -> Image {
        let (width, height) = self.size;
        let mut out = Image::new(width, height);
        let zoom = self.zoom.max(1) as i32;
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let sx = self.center.0 + (x - width as i32 / 2) / zoom;
                let sy = self.center.1 + (y - height as i32 / 2) / zoom;
                if sx >= 0 && sy >= 0 && (sx as u32) < source.width && (sy as u32) < source.height {
                    out.set(x as u32, y as u32, source.pixel(sx as u32, sy as u32));
                }
            }
        }
        if grid {
            for x in (0..width as i32).step_by(zoom as usize) {
                out.fill_rect(x, 0, 1, height as i32, Rgba::new(0, 0, 0).with_alpha(40));
            }
            for y in (0..height as i32).step_by(zoom as usize) {
                out.fill_rect(0, y, width as i32, 1, Rgba::new(0, 0, 0).with_alpha(40));
            }
        }
        use crate::canvas::Draw;
        out.frame_rect(0, 0, width as i32, height as i32, 1, Rgba::new(220, 220, 220));
        out
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PageMode {
    Fit,
    Actual,
    Zoomed,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct PageViewer {
    pub pages: Vec<Page>,
    pub current: usize,
    pub zoom: u32,
    pub pan: (i32, i32),
    pub mode: PageMode,
}

impl PageViewer {
    pub fn new(pages: Vec<Page>) -> Self {
        Self { pages, current: 0, zoom: 100, pan: (0, 0), mode: PageMode::Fit }
    }

    pub fn next_page(&mut self) -> bool {
        if self.current + 1 < self.pages.len() {
            self.current += 1;
            true
        } else {
            false
        }
    }

    pub fn previous_page(&mut self) -> bool {
        if self.current > 0 {
            self.current -= 1;
            true
        } else {
            false
        }
    }

    pub fn zoom_in(&mut self) {
        self.zoom = (self.zoom + 25).min(800);
        self.mode = PageMode::Zoomed;
    }

    pub fn zoom_out(&mut self) {
        self.zoom = self.zoom.saturating_sub(25).max(25);
        self.mode = if self.zoom == 100 { PageMode::Actual } else { PageMode::Zoomed };
    }

    pub fn fit(&mut self) {
        self.zoom = 100;
        self.mode = PageMode::Fit;
        self.pan = (0, 0);
    }

    pub fn pan_by(&mut self, dx: i32, dy: i32) {
        self.pan = (self.pan.0 + dx, self.pan.1 + dy);
    }

    pub fn current_page(&self) -> Option<&Page> {
        self.pages.get(self.current)
    }

    pub fn render(&self, width: u32, height: u32) -> Image {
        self.render_with_theme(width, height, &Theme::default())
    }

    pub fn render_with_theme(&self, width: u32, height: u32, theme: &Theme) -> Image {
        let mut image = Image::filled(width, height, theme.panel_bg);
        let page = self.current_page();
        let margin = 24;
        let page_rect = (margin, margin, width as i32 - margin * 2, height as i32 - margin * 2);
        image.fill_rect(page_rect.0, page_rect.1, page_rect.2, page_rect.3, theme.bg);
        image.frame_rect(
            page_rect.0,
            page_rect.1,
            page_rect.2,
            page_rect.3,
            1,
            theme.panel_border,
        );
        if let Some(page) = page {
            image.text(page_rect.0 + 8, page_rect.1 + 8, &page.title, 2, theme.fg);
            let mut y = page_rect.1 + 32;
            for line in page.body.lines() {
                if y + 10 > page_rect.1 + page_rect.3 {
                    break;
                }
                image.text(
                    page_rect.0 + 8 + self.pan.0,
                    y + self.pan.1,
                    line,
                    1,
                    theme.fg,
                );
                y += 10;
            }
        }
        image.fill_rect(0, height as i32 - 16, width as i32, 16, theme.panel_bg);
        image.text(
            8,
            height as i32 - 13,
            &format!("{}/{}  {}%  {:?}", self.current + 1, self.pages.len(), self.zoom, self.mode),
            1,
            theme.fg,
        );
        image
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SysStat {
    pub cpus: Vec<[u64; 10]>,
}

/// Cumulative kernel counters from two `/dev/sysstat` samples.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SysStatDelta {
    pub context_switches: u64,
    pub interrupts: u64,
    pub syscalls: u64,
    pub faults: u64,
}

impl SysStat {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut cpus = Vec::new();
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.is_empty() {
                continue;
            }
            if fields.len() < 10 {
                return Err(format!("sysstat line has {} fields", fields.len()));
            }
            let mut values = [0u64; 10];
            for (index, field) in fields.iter().take(10).enumerate() {
                values[index] = field.parse().map_err(|_| format!("bad sysstat field {field}"))?;
            }
            cpus.push(values);
        }
        Ok(Self { cpus })
    }

    /// Busy fraction from user+nice+system over the first four counters.
    pub fn busy(&self, cpu: usize) -> Option<f32> {
        let values = self.cpus.get(cpu)?;
        let total: u64 = values[..4].iter().sum();
        if total == 0 {
            return Some(0.0);
        }
        Some((values[0] + values[1] + values[2]) as f32 / total as f32)
    }

    pub fn aggregate_busy(&self) -> f32 {
        if self.cpus.is_empty() {
            return 0.0;
        }
        self.cpus.iter().enumerate().filter_map(|(index, _)| self.busy(index)).sum::<f32>()
            / self.cpus.len() as f32
    }

    /// Live r9 line: id, csw, intr, syscall, fault, tlb, tlbpurge,
    /// load_milli, idle_pct, irq_pct.  Busy is `100 - idle_pct`.
    pub fn live_busy_cpu(&self, cpu: usize) -> Option<f32> {
        let values = self.cpus.get(cpu)?;
        if values[8] <= 100 {
            Some((100 - values[8]) as f32 / 100.0)
        } else {
            Some(values[7].min(1000) as f32 / 1000.0)
        }
    }

    pub fn live_busy(&self) -> f32 {
        if self.cpus.is_empty() {
            return 0.0;
        }
        self.cpus.iter().enumerate().filter_map(|(index, _)| self.live_busy_cpu(index)).sum::<f32>()
            / self.cpus.len() as f32
    }

    /// Differences of the cumulative counters between two samples.
    pub fn delta(&self, prev: &SysStat) -> SysStatDelta {
        let mut delta = SysStatDelta::default();
        for (current, previous) in self.cpus.iter().zip(prev.cpus.iter()) {
            delta.context_switches += current[1].saturating_sub(previous[1]);
            delta.interrupts += current[2].saturating_sub(previous[2]);
            delta.syscalls += current[3].saturating_sub(previous[3]);
            delta.faults += current[4].saturating_sub(previous[4]);
        }
        delta
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SwapStat {
    pub used: u64,
    pub total: u64,
    pub mem_total_bytes: u64,
    pub pagesize: u64,
    pub kernel_pages: u64,
    pub user_used: u64,
    pub user_total: u64,
    pub zram_bytes: u64,
    pub pager_passes: u64,
    pub pages_out: u64,
    pub pages_in: u64,
}

fn parse_kv_pairs(text: &str) -> Vec<(&str, u64)> {
    text.split_whitespace()
        .filter_map(|token| token.split_once('='))
        .filter_map(|(key, value)| value.parse::<u64>().ok().map(|value| (key, value)))
        .collect()
}

impl SwapStat {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut swap = Self::default();
        let mut recognized = false;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("used") {
                let value = rest.trim_start_matches([' ', '=']).trim();
                swap.used = value
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .parse()
                    .map_err(|_| "bad swap used")?;
                recognized = true;
                continue;
            }
            if let Some(rest) = line.strip_prefix("total") {
                let value = rest.trim_start_matches([' ', '=']).trim();
                swap.total = value
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .parse()
                    .map_err(|_| "bad swap total")?;
                recognized = true;
                continue;
            }
            if let Some(rest) = line.strip_prefix("zram:") {
                for (key, value) in parse_kv_pairs(rest) {
                    if key == "bytes" {
                        swap.zram_bytes = value;
                    }
                }
                recognized = true;
                continue;
            }
            if let Some(rest) = line.strip_prefix("pager:") {
                for (key, value) in parse_kv_pairs(rest) {
                    match key {
                        "passes" => swap.pager_passes = value,
                        "out" => swap.pages_out = value,
                        "in" => swap.pages_in = value,
                        _ => {}
                    }
                }
                recognized = true;
                continue;
            }
            if line.starts_with("tier2:")
                || line.starts_with("evictor:")
                || line.starts_with("palloc.")
                || line.starts_with("blocks ")
            {
                recognized = true;
                continue;
            }
            if let Some((left, rest)) = line.split_once('/') {
                let mut parts = rest.split_whitespace();
                if let (Some(right), Ok(left_value)) =
                    (parts.next(), left.trim().parse::<u64>())
                    && let Ok(right_value) = right.parse::<u64>()
                {
                    let kind = parts.collect::<Vec<_>>().join(" ");
                    if kind == "swap" {
                        swap.used = left_value;
                        swap.total = right_value;
                        recognized = true;
                        continue;
                    }
                    if kind.starts_with("user") {
                        swap.user_used = left_value;
                        swap.user_total = right_value;
                        recognized = true;
                        continue;
                    }
                    if kind.starts_with("kernel") {
                        recognized = true;
                        continue;
                    }
                }
            }
            let mut tokens = line.split_whitespace();
            if let (Some(first), Some(second)) = (tokens.next(), tokens.next())
                && let Ok(value) = first.parse::<u64>()
            {
                match second {
                    "memory" => {
                        swap.mem_total_bytes = value;
                        recognized = true;
                        continue;
                    }
                    "pagesize" => {
                        swap.pagesize = value;
                        recognized = true;
                        continue;
                    }
                    "kernel" => {
                        swap.kernel_pages = value;
                        recognized = true;
                        continue;
                    }
                    _ => {}
                }
            }
            if let Ok(value) = line.parse::<u64>() {
                if swap.total == 0 {
                    swap.total = value;
                } else {
                    swap.used = value;
                }
                recognized = true;
            }
        }
        if !recognized {
            return Err("no swap stat".into());
        }
        Ok(swap)
    }

    pub fn fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { self.used as f32 / self.total as f32 }
    }

    pub fn memory_fraction(&self) -> f32 {
        if self.mem_total_bytes > 0 && self.pagesize > 0 {
            let total_pages = self.mem_total_bytes / self.pagesize;
            if total_pages > 0 {
                let used_pages = self.user_used.saturating_add(self.kernel_pages);
                return (used_pages as f32 / total_pages as f32).clamp(0.0, 1.0);
            }
        }
        if self.user_total > 0 {
            return (self.user_used as f32 / self.user_total as f32).clamp(0.0, 1.0);
        }
        self.fraction().clamp(0.0, 1.0)
    }

    /// Pages paged out plus in between two `#c/swap` samples.
    pub fn pager_delta(&self, prev: &SwapStat) -> u64 {
        let out = self.pages_out.saturating_sub(prev.pages_out);
        let input = self.pages_in.saturating_sub(prev.pages_in);
        out.saturating_add(input)
    }
}

/// `/net/ether0/stats` (`#I/ether0/stats`) packet and byte counters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EtherStat {
    pub in_packets: u64,
    pub in_bytes: u64,
    pub out_packets: u64,
    pub out_bytes: u64,
}

fn first_two_numbers(line: &str) -> (u64, u64) {
    let mut numbers = line
        .split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<u64>().ok());
    (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0))
}

impl EtherStat {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut stat = Self::default();
        let mut recognized = false;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("in:") || lower.starts_with("in ") || lower.starts_with("rx") {
                let (packets, bytes) = first_two_numbers(line);
                stat.in_packets = packets;
                stat.in_bytes = bytes;
                recognized = true;
            } else if lower.starts_with("out:") || lower.starts_with("out ") || lower.starts_with("tx")
            {
                let (packets, bytes) = first_two_numbers(line);
                stat.out_packets = packets;
                stat.out_bytes = bytes;
                recognized = true;
            }
        }
        if !recognized {
            return Err("no ether stats".into());
        }
        Ok(stat)
    }

    pub fn packet_delta(&self, prev: &EtherStat) -> u64 {
        self.in_packets
            .saturating_sub(prev.in_packets)
            .saturating_add(self.out_packets.saturating_sub(prev.out_packets))
    }

    pub fn byte_delta(&self, prev: &EtherStat) -> u64 {
        self.in_bytes
            .saturating_sub(prev.in_bytes)
            .saturating_add(self.out_bytes.saturating_sub(prev.out_bytes))
    }
}

/// GPU busy-time and job telemetry parsed from `#G/v3d/stats`
/// (`jobs <n> busy_ns <ns> resets <n>`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GpuStat {
    pub jobs: u64,
    pub busy_ns: u64,
    pub resets: u32,
}

impl GpuStat {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut stat = Self::default();
        let mut saw_any = false;
        let mut tokens = text.split_whitespace();
        while let Some(key) = tokens.next() {
            let Some(val) = tokens.next() else { break };
            match key {
                "jobs" => {
                    stat.jobs = val.parse().map_err(|_| format!("gpu stats: bad jobs {val}"))?;
                    saw_any = true;
                }
                "busy_ns" => {
                    stat.busy_ns =
                        val.parse().map_err(|_| format!("gpu stats: bad busy_ns {val}"))?;
                    saw_any = true;
                }
                "resets" => {
                    stat.resets =
                        val.parse().map_err(|_| format!("gpu stats: bad resets {val}"))?;
                    saw_any = true;
                }
                _ => {}
            }
        }
        if !saw_any {
            return Err("no gpu stats".into());
        }
        Ok(stat)
    }

    pub fn busy_ns_delta(&self, prev: &GpuStat) -> u64 {
        self.busy_ns.saturating_sub(prev.busy_ns)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub enum Metric {
    Load,
    Mem,
    Gpu,
    Swap,
    Syscall,
    Intr,
    Fault,
    Ctx,
    Ether,
}

pub const STATS_HISTORY_CAP: usize = 1024;

pub const STATS_MENU: [&str; 9] =
    ["load", "mem", "gpu", "swap", "syscall", "intr", "fault", "ether", "exit"];

impl Metric {
    pub const ALL: [Metric; 9] = [
        Metric::Load,
        Metric::Mem,
        Metric::Gpu,
        Metric::Swap,
        Metric::Syscall,
        Metric::Intr,
        Metric::Fault,
        Metric::Ctx,
        Metric::Ether,
    ];

    pub fn index(self) -> usize {
        match self {
            Metric::Load => 0,
            Metric::Mem => 1,
            Metric::Gpu => 2,
            Metric::Swap => 3,
            Metric::Syscall => 4,
            Metric::Intr => 5,
            Metric::Fault => 6,
            Metric::Ctx => 7,
            Metric::Ether => 8,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Metric::Load => "load",
            Metric::Mem => "mem",
            Metric::Gpu => "gpu",
            Metric::Swap => "swap",
            Metric::Syscall => "syscall",
            Metric::Intr => "intr",
            Metric::Fault => "fault",
            Metric::Ctx => "ctx",
            Metric::Ether => "ether",
        }
    }

    pub fn color(self) -> Rgba {
        self.color_for(&Theme::default())
    }

    pub fn color_for(self, theme: &Theme) -> Rgba {
        match self {
            Metric::Load => theme.ok,
            Metric::Mem => theme.accent,
            Metric::Gpu => mix(theme.ok, theme.warning, 50),
            Metric::Swap => theme.warning,
            Metric::Syscall => mix(theme.accent, theme.warning, 50),
            Metric::Intr => mix(theme.accent, theme.error, 50),
            Metric::Fault => theme.error,
            Metric::Ctx => mix(theme.accent, theme.fg, 50),
            Metric::Ether => mix(theme.accent, theme.ok, 50),
        }
    }

    pub fn is_fraction(self) -> bool {
        matches!(self, Metric::Load | Metric::Mem | Metric::Gpu)
    }

    fn value(self, rates: &StatsRates) -> f32 {
        match self {
            Metric::Load => rates.load,
            Metric::Mem => rates.mem,
            Metric::Gpu => rates.gpu,
            Metric::Swap => rates.swap,
            Metric::Syscall => rates.syscall,
            Metric::Intr => rates.intr,
            Metric::Fault => rates.fault,
            Metric::Ctx => rates.ctx,
            Metric::Ether => rates.ether,
        }
    }

    fn format_value(self, value: f32, swap_used: f32) -> String {
        match self {
            Metric::Load | Metric::Mem | Metric::Gpu => format!("{:.0}%", value * 100.0),
            Metric::Swap => format!("{:.0}/s {:.0}% used", value, swap_used * 100.0),
            Metric::Syscall | Metric::Intr | Metric::Fault | Metric::Ctx => {
                format!("{:.0}/s", value)
            }
            Metric::Ether => format!("{:.0} pkt/s", value),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatsFlags {
    pub load: bool,
    pub mem: bool,
    pub gpu: bool,
    pub per_cpu: bool,
    pub swap: bool,
    pub syscall: bool,
    pub intr: bool,
    pub fault: bool,
    pub ctx: bool,
    pub ether: bool,
    pub scale: f32,
    pub duration_secs: Option<u64>,
}

impl Default for StatsFlags {
    fn default() -> Self {
        Self {
            load: true,
            mem: true,
            gpu: false,
            per_cpu: false,
            swap: false,
            syscall: false,
            intr: false,
            fault: false,
            ctx: false,
            ether: false,
            scale: 1.0,
            duration_secs: None,
        }
    }
}

impl StatsFlags {
    pub fn parse_args(args: &[String]) -> Result<Self, String> {
        let mut flags = StatsFlags {
            load: false,
            mem: false,
            gpu: false,
            per_cpu: false,
            swap: false,
            syscall: false,
            intr: false,
            fault: false,
            ctx: false,
            ether: false,
            scale: 1.0,
            duration_secs: None,
        };
        let mut selected = false;
        let mut index = 0;
        while index < args.len() {
            let arg = &args[index];
            index += 1;
            let Some(body) = arg.strip_prefix('-').filter(|body| !body.is_empty()) else {
                continue;
            };
            let chars: Vec<char> = body.chars().collect();
            let mut position = 0;
            while position < chars.len() {
                let flag = chars[position];
                position += 1;
                match flag {
                    'l' => {
                        flags.load = true;
                        selected = true;
                    }
                    'm' => {
                        flags.mem = true;
                        selected = true;
                    }
                    'g' => {
                        flags.gpu = true;
                        selected = true;
                    }
                    'p' => {
                        flags.per_cpu = true;
                        selected = true;
                    }
                    'e' => {
                        flags.ether = true;
                        selected = true;
                    }
                    's' => {
                        flags.syscall = true;
                        selected = true;
                    }
                    'i' => {
                        flags.intr = true;
                        selected = true;
                    }
                    'c' => {
                        flags.ctx = true;
                        selected = true;
                    }
                    'f' => {
                        flags.fault = true;
                        selected = true;
                    }
                    'w' => {
                        flags.swap = true;
                        selected = true;
                    }
                    '8' => {
                        flags.load = true;
                        flags.mem = true;
                        selected = true;
                    }
                    'S' | 'T' => {
                        let tail: String = chars[position..].iter().collect();
                        position = chars.len();
                        let value = if !tail.is_empty() {
                            tail
                        } else if index < args.len() {
                            let value = args[index].clone();
                            index += 1;
                            value
                        } else {
                            return Err(format!("stats: -{flag} needs a value"));
                        };
                        if flag == 'S' {
                            let scale: f32 = value
                                .parse()
                                .map_err(|_| format!("stats: bad scale {value}"))?;
                            if !(scale.is_finite() && scale > 0.0) {
                                return Err(format!("stats: bad scale {value}"));
                            }
                            flags.scale = scale;
                        } else {
                            let secs: u64 =
                                value.parse().map_err(|_| format!("stats: bad time {value}"))?;
                            flags.duration_secs = Some(secs);
                        }
                    }
                    _ => return Err(format!("stats: unknown flag -{flag}")),
                }
            }
        }
        if !selected {
            flags.load = true;
            flags.mem = true;
        }
        Ok(flags)
    }

    pub fn enabled(&self, metric: Metric) -> bool {
        match metric {
            Metric::Load => self.load,
            Metric::Mem => self.mem,
            Metric::Gpu => self.gpu,
            Metric::Swap => self.swap,
            Metric::Syscall => self.syscall,
            Metric::Intr => self.intr,
            Metric::Fault => self.fault,
            Metric::Ctx => self.ctx,
            Metric::Ether => self.ether,
        }
    }

    pub fn set(&mut self, metric: Metric, on: bool) {
        match metric {
            Metric::Load => self.load = on,
            Metric::Mem => self.mem = on,
            Metric::Gpu => self.gpu = on,
            Metric::Swap => self.swap = on,
            Metric::Syscall => self.syscall = on,
            Metric::Intr => self.intr = on,
            Metric::Fault => self.fault = on,
            Metric::Ctx => self.ctx = on,
            Metric::Ether => self.ether = on,
        }
    }

    pub fn toggle(&mut self, metric: Metric) {
        self.set(metric, !self.enabled(metric));
    }

    pub fn visible(&self) -> Vec<Metric> {
        Metric::ALL.iter().copied().filter(|metric| self.enabled(*metric)).collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StatsRates {
    pub load: f32,
    pub mem: f32,
    pub gpu: f32,
    pub swap: f32,
    pub swap_used: f32,
    pub syscall: f32,
    pub intr: f32,
    pub fault: f32,
    pub ctx: f32,
    pub ether: f32,
}

#[derive(Clone, Debug)]
pub struct StatsHistory {
    pub flags: StatsFlags,
    pub theme: Theme,
    pub cap: usize,
    histories: [VecDeque<f32>; 9],
    cpu_histories: Vec<VecDeque<f32>>,
    enabled_cpus: Vec<bool>,
    pub last: StatsRates,
    pub total_samples: usize,
    prev_sys: Option<SysStat>,
    prev_swap: Option<SwapStat>,
    prev_ether: Option<EtherStat>,
    prev_gpu: Option<GpuStat>,
}

impl StatsHistory {
    pub fn new(flags: StatsFlags) -> Self {
        Self::with_theme(flags, Theme::default())
    }

    pub fn with_theme(flags: StatsFlags, theme: Theme) -> Self {
        Self {
            flags,
            theme,
            cap: STATS_HISTORY_CAP,
            histories: std::array::from_fn(|_| VecDeque::new()),
            cpu_histories: Vec::new(),
            enabled_cpus: Vec::new(),
            last: StatsRates::default(),
            total_samples: 0,
            prev_sys: None,
            prev_swap: None,
            prev_ether: None,
            prev_gpu: None,
        }
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    pub fn observe(
        &mut self,
        sys: &SysStat,
        swap: &SwapStat,
        ether: Option<&EtherStat>,
        dt_secs: f32,
    ) -> StatsRates {
        self.observe_with_gpu(sys, swap, ether, None, dt_secs)
    }

    pub fn observe_with_gpu(
        &mut self,
        sys: &SysStat,
        swap: &SwapStat,
        ether: Option<&EtherStat>,
        gpu: Option<&GpuStat>,
        dt_secs: f32,
    ) -> StatsRates {
        let dt = if dt_secs.is_finite() && dt_secs > 0.0 { dt_secs } else { 1.0 };
        let delta = match &self.prev_sys {
            Some(prev) => sys.delta(prev),
            None => SysStatDelta::default(),
        };
        let swap_pages = match &self.prev_swap {
            Some(prev) => swap.pager_delta(prev),
            None => 0,
        };
        let ether_packets = match (&self.prev_ether, ether) {
            (Some(prev), Some(current)) => current.packet_delta(prev),
            _ => 0,
        };
        let gpu_busy = match (&self.prev_gpu, gpu) {
            (Some(prev), Some(current)) => {
                let busy_ns = current.busy_ns_delta(prev) as f32;
                (busy_ns / (dt * 1_000_000_000.0)).clamp(0.0, 1.0)
            }
            _ => 0.0,
        };
        let rates = StatsRates {
            load: sys.live_busy(),
            mem: swap.memory_fraction(),
            gpu: gpu_busy,
            swap: swap_pages as f32 / dt,
            swap_used: swap.fraction(),
            syscall: delta.syscalls as f32 / dt,
            intr: delta.interrupts as f32 / dt,
            fault: delta.faults as f32 / dt,
            ctx: delta.context_switches as f32 / dt,
            ether: ether_packets as f32 / dt,
        };
        let cap = self.cap.max(1);
        for metric in Metric::ALL {
            let history = &mut self.histories[metric.index()];
            if history.len() >= cap {
                history.pop_front();
            }
            history.push_back(metric.value(&rates));
        }
        if sys.cpus.len() > self.cpu_histories.len() {
            let default_on = self.flags.per_cpu;
            while self.cpu_histories.len() < sys.cpus.len() {
                self.cpu_histories.push(VecDeque::new());
                self.enabled_cpus.push(default_on);
            }
        }
        for (cpu, history) in self.cpu_histories.iter_mut().enumerate() {
            let busy = sys.live_busy_cpu(cpu).unwrap_or(0.0);
            if history.len() >= cap {
                history.pop_front();
            }
            history.push_back(busy);
        }
        self.last = rates;
        self.total_samples += 1;
        self.prev_sys = Some(sys.clone());
        self.prev_swap = Some(swap.clone());
        if let Some(ether) = ether {
            self.prev_ether = Some(ether.clone());
        }
        if let Some(gpu) = gpu {
            self.prev_gpu = Some(*gpu);
        }
        rates
    }

    pub fn history(&self, metric: Metric) -> &VecDeque<f32> {
        &self.histories[metric.index()]
    }

    pub fn latest(&self, metric: Metric) -> Option<f32> {
        self.histories[metric.index()].back().copied()
    }

    pub fn visible(&self) -> Vec<Metric> {
        self.flags.visible()
    }

    pub fn toggle_metric(&mut self, metric: Metric) {
        self.flags.toggle(metric);
    }

    pub fn cpu_count(&self) -> usize {
        self.cpu_histories.len()
    }

    pub fn cpu_enabled(&self, cpu: usize) -> bool {
        self.enabled_cpus.get(cpu).copied().unwrap_or(false)
    }

    pub fn toggle_cpu(&mut self, cpu: usize) {
        if let Some(slot) = self.enabled_cpus.get_mut(cpu) {
            *slot = !*slot;
        }
    }

    pub fn toggle_all_cpus(&mut self) {
        let turn_on = self.enabled_cpus.iter().any(|&on| !on);
        for slot in &mut self.enabled_cpus {
            *slot = turn_on;
        }
    }

    pub fn visible_cpus(&self) -> Vec<usize> {
        self.enabled_cpus
            .iter()
            .enumerate()
            .filter_map(|(cpu, &on)| on.then_some(cpu))
            .collect()
    }

    pub fn cpu_history(&self, cpu: usize) -> Option<&VecDeque<f32>> {
        self.cpu_histories.get(cpu)
    }

    pub fn latest_cpu(&self, cpu: usize) -> Option<f32> {
        self.cpu_histories.get(cpu)?.back().copied()
    }

    /// Dynamic right-click menu entries: standard meters, each detected core
    /// (`cpu0`..`cpuN`), and `exit`.
    pub fn menu_items(&self) -> Vec<String> {
        let mut items: Vec<String> =
            STATS_MENU[..STATS_MENU.len() - 1].iter().map(|s| (*s).to_string()).collect();
        for cpu in 0..self.cpu_histories.len() {
            items.push(format!("cpu{cpu}"));
        }
        items.push("exit".to_string());
        items
    }

    /// Apply a choice from [`Self::menu_items`]; returns true for `exit`.
    pub fn apply_dynamic_menu_item(&mut self, item: usize) -> bool {
        let base_count = STATS_MENU.len() - 1;
        if item < base_count {
            return self.apply_menu_item(item);
        }
        let cpu = item - base_count;
        if cpu < self.cpu_histories.len() {
            self.toggle_cpu(cpu);
            return false;
        }
        cpu == self.cpu_histories.len()
    }

    /// Apply a choice from [`STATS_MENU`]; returns true for `exit`.
    pub fn apply_menu_item(&mut self, item: usize) -> bool {
        match item {
            0 => {
                self.flags.toggle(Metric::Load);
                false
            }
            1 => {
                self.flags.toggle(Metric::Mem);
                false
            }
            2 => {
                self.flags.toggle(Metric::Gpu);
                false
            }
            3 => {
                self.flags.toggle(Metric::Swap);
                false
            }
            4 => {
                self.flags.toggle(Metric::Syscall);
                false
            }
            5 => {
                self.flags.toggle(Metric::Intr);
                false
            }
            6 => {
                self.flags.toggle(Metric::Fault);
                false
            }
            7 => {
                self.flags.toggle(Metric::Ether);
                false
            }
            8 => true,
            _ => false,
        }
    }

    fn layout_slots(count: usize, width: u32, height: u32) -> Vec<(i32, i32, u32, u32)> {
        if count == 0 || width == 0 || height == 0 {
            return Vec::new();
        }
        let header_height = if height > 32 { 16u32 } else { 0 };
        let content_height = height.saturating_sub(header_height).max(1);
        let count_u32 = count as u32;
        let mut rects = Vec::with_capacity(count);
        if width >= height.saturating_mul(3) && count_u32 > 1 {
            let total_w = width.saturating_sub(8).max(1);
            let gap = 4u32;
            let cell_w = (total_w.saturating_sub(gap * (count_u32 - 1)) / count_u32).max(1);
            let y = header_height as i32;
            let h = content_height.saturating_sub(4).max(1);
            let mut x = 4i32;
            for index in 0..count {
                let w = if index + 1 == count {
                    (width as i32 - 4 - x).max(1) as u32
                } else {
                    cell_w
                };
                rects.push((x, y, w, h));
                x += (cell_w + gap) as i32;
            }
            return rects;
        }
        let base_height = (content_height / count_u32).max(1);
        let mut y = header_height as i32;
        for index in 0..count {
            let remaining = height as i32 - y;
            if remaining <= 0 {
                break;
            }
            let cell_height = if index + 1 == count {
                remaining.max(1)
            } else {
                (base_height as i32).min(remaining)
            };
            let x = 4i32;
            let w = width.saturating_sub(8).max(1);
            let h = (cell_height as u32).saturating_sub(2).max(1);
            rects.push((x, y, w, h));
            y += cell_height;
        }
        rects
    }

    pub fn chart_rects(&self, width: u32, height: u32) -> Vec<(Metric, (i32, i32, u32, u32))> {
        let metrics = self.flags.visible();
        metrics
            .into_iter()
            .zip(Self::layout_slots(self.flags.visible().len(), width, height))
            .collect()
    }

    pub fn render(&self, width: u32, height: u32) -> Image {
        enum Panel {
            Metric(Metric),
            Cpu(usize),
        }

        let width = width.max(1);
        let height = height.max(1);
        let theme = &self.theme;
        let mut image = Image::filled(width, height, theme.bg);
        let mut panels: Vec<Panel> = self.flags.visible().into_iter().map(Panel::Metric).collect();
        for cpu in self.visible_cpus() {
            panels.push(Panel::Cpu(cpu));
        }
        if panels.is_empty() {
            image.text(6, 6, "stats: no metrics (button 3)", 1, theme.muted);
            return image;
        }
        if height > 32 {
            let header = format!("stats {} samples  S={:.1}", self.total_samples, self.flags.scale);
            image.text(4, 3, &header, 1, theme.accent);
        }
        let grid = theme.graph_grid;
        let slots = Self::layout_slots(panels.len(), width, height);
        for (panel, (rx, ry, rw, rh)) in panels.into_iter().zip(slots) {
            image.fill_rect(rx, ry, rw as i32, rh as i32, theme.graph_bg);
            for quarter in 1..4 {
                let gy = ry + (rh as i32 * quarter) / 4;
                image.fill_rect(rx, gy, rw as i32, 1, grid);
            }
            let mut gx = rx + 20;
            while gx < rx + rw as i32 {
                image.fill_rect(gx, ry, 1, rh as i32, grid);
                gx += 20;
            }
            image.frame_rect(rx, ry, rw as i32, rh as i32, 1, theme.graph_border);
            let (color, values, is_fraction, name, label): (
                Rgba,
                &VecDeque<f32>,
                bool,
                String,
                String,
            ) = match panel {
                Panel::Metric(metric) => {
                    let values = &self.histories[metric.index()];
                    let latest = values.back().copied().unwrap_or(0.0);
                    let label = format!(
                        "{} {}",
                        metric.name(),
                        metric.format_value(latest, self.last.swap_used)
                    );
                    (
                        metric.color_for(theme),
                        values,
                        metric.is_fraction(),
                        metric.name().to_string(),
                        label,
                    )
                }
                Panel::Cpu(cpu) => {
                    let values = &self.cpu_histories[cpu];
                    let latest = values.back().copied().unwrap_or(0.0);
                    let tint = match cpu % 4 {
                        0 => theme.ok,
                        1 => mix(theme.ok, theme.accent, 35),
                        2 => mix(theme.ok, theme.warning, 35),
                        _ => mix(theme.accent, theme.ok, 65),
                    };
                    let name = format!("cpu{cpu}");
                    let label = format!("cpu{cpu} {:.0}%", latest * 100.0);
                    (tint, values, true, name, label)
                }
            };
            if values.is_empty() {
                image.text(rx + 4, ry + 2, &name, 1, color);
                continue;
            }
            let scale = self.flags.scale.max(0.0001);
            let max_value = if is_fraction {
                1.0
            } else {
                let peak = values.iter().copied().fold(0.0f32, f32::max) * scale;
                peak.max(1.0)
            };
            let plot_x = rx + 2;
            let plot_w = (rw as i32 - 4).max(1);
            let plot_bottom = ry + rh as i32 - 2;
            let plot_top = ry + 2;
            let plot_h = (plot_bottom - plot_top).max(1);
            let n = values.len().min(plot_w as usize);
            let start = values.len() - n;
            for index in 0..n {
                let value = values[start + index] * scale;
                let norm = if max_value > 0.0 {
                    (value / max_value).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let bar_h = (norm * plot_h as f32).round() as i32;
                if bar_h > 0 {
                    let x = plot_x + (index as i32 * plot_w / n as i32).min(plot_w - 1);
                    let next_x = plot_x + ((index as i32 + 1) * plot_w / n as i32);
                    let column_w = (next_x - x).max(1);
                    image.fill_rect(x, plot_bottom - bar_h, column_w, bar_h, color);
                }
            }
            image.fill_rect(rx + 2, ry + 1, crate::canvas::text_width(&label, 1) + 4, 9, theme.graph_bg);
            image.text(rx + 4, ry + 2, &label, 1, color);
        }
        image
    }
}

pub fn stats_image(sys: &SysStat, swap: &SwapStat, width: u32, height: u32) -> Image {
    stats_image_with_theme(sys, swap, width, height, &Theme::default())
}

pub fn stats_image_with_theme(
    sys: &SysStat,
    swap: &SwapStat,
    width: u32,
    height: u32,
    theme: &Theme,
) -> Image {
    let mut image = Image::filled(width, height, theme.bg);
    image.text(8, 6, "CPU", 1, theme.fg);
    let graph_top = 20;
    let graph_height = (height as i32 - 44).max(10);
    for (index, cpu) in sys.cpus.iter().enumerate() {
        let busy = sys.busy(index).unwrap_or(0.0);
        let y = graph_top + index as i32 * (graph_height / sys.cpus.len().max(1) as i32);
        image.fill_rect(8, y, width as i32 - 16, 8, theme.graph_bg);
        image.fill_rect(
            8,
            y,
            ((width as i32 - 16) as f32 * busy) as i32,
            8,
            theme.ok,
        );
        image.text(
            12,
            y + 10,
            &format!("cpu{index} {:.0}%", busy * 100.0),
            1,
            theme.muted,
        );
        let _ = cpu;
    }
    let swap_y = height as i32 - 22;
    image.text(8, swap_y - 10, &format!("swap {:.0}%", swap.fraction() * 100.0), 1, theme.fg);
    image.fill_rect(8, swap_y, width as i32 - 16, 6, theme.graph_bg);
    image.fill_rect(
        8,
        swap_y,
        ((width as i32 - 16) as f32 * swap.fraction()) as i32,
        6,
        theme.warning,
    );
    image
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WinWatch {
    pub labels: Vec<(u32, String)>,
}

impl WinWatch {
    pub fn parse(text: &str) -> Self {
        let mut labels = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let (id, label) =
                line.split_once('\t').or_else(|| line.split_once(' ')).unwrap_or(("0", line));
            labels.push((id.parse().unwrap_or(0), label.to_string()));
        }
        Self { labels }
    }

    pub fn render(&self, width: u32, height: u32, active: Option<u32>) -> Image {
        self.render_with_theme(width, height, active, &Theme::default())
    }

    pub fn render_with_theme(
        &self,
        width: u32,
        height: u32,
        active: Option<u32>,
        theme: &Theme,
    ) -> Image {
        let mut image = Image::filled(width, height, theme.bg);
        image.text(6, 5, "WINDOWS", 1, theme.accent);
        let mut y = 20;
        for (id, label) in &self.labels {
            if y + 12 > height as i32 {
                break;
            }
            if active == Some(*id) {
                image.fill_rect(4, y - 2, width as i32 - 8, 13, theme.selection_bg);
            }
            image.text(8, y, &format!("{id} {label}"), 1, theme.fg);
            y += 14;
        }
        image
    }

    pub fn wctl_command() -> &'static str {
        "unhide\ntop\n"
    }

    pub fn wctl_path(id: u32) -> String {
        format!("/dev/wsys/{id}/wctl")
    }

    /// Screen rectangles of the clickable window tiles, in label order.
    pub fn tile_rects(&self, width: u32, height: u32) -> Vec<(u32, i32, i32, u32, u32)> {
        if width == 0 || height == 0 || self.labels.is_empty() {
            return Vec::new();
        }
        let margin = 6i32;
        let gap = 4i32;
        let header = if height >= 40 { 16i32 } else { 0i32 };
        let usable_width = (width as i32 - margin * 2).max(1);
        let min_tile_width = 110i32;
        let cols = (((usable_width + gap) / (min_tile_width + gap)).max(1)) as usize;
        let tile_width = ((usable_width - gap * (cols as i32 - 1)) / cols as i32).max(1);
        let tile_height = 34i32;
        let mut tiles = Vec::new();
        for (index, (id, _)) in self.labels.iter().enumerate() {
            let col = index % cols;
            let row = index / cols;
            let x = margin + col as i32 * (tile_width + gap);
            let y = header + margin + row as i32 * (tile_height + gap);
            if y + tile_height > height as i32 {
                break;
            }
            tiles.push((*id, x, y, tile_width as u32, tile_height as u32));
        }
        tiles
    }

    pub fn hit_test(&self, x: i32, y: i32, width: u32, height: u32) -> Option<u32> {
        self.tile_rects(width, height).into_iter().find_map(
            |(id, tx, ty, tw, th)| {
                if x >= tx && y >= ty && x < tx + tw as i32 && y < ty + th as i32 {
                    Some(id)
                } else {
                    None
                }
            },
        )
    }

    pub fn render_tiles(&self, width: u32, height: u32, active: Option<u32>) -> Image {
        self.render_tiles_with_theme(width, height, active, &Theme::default())
    }

    pub fn render_tiles_with_theme(
        &self,
        width: u32,
        height: u32,
        active: Option<u32>,
        theme: &Theme,
    ) -> Image {
        let width = width.max(1);
        let height = height.max(1);
        let mut image = Image::filled(width, height, theme.bg);
        if height >= 40 {
            image.text(6, 4, "WINDOWS", 1, theme.accent);
        }
        let tiles = self.tile_rects(width, height);
        for (index, (id, x, y, w, h)) in tiles.into_iter().enumerate() {
            let is_active = active == Some(id);
            let background = if is_active { theme.selection_bg } else { theme.tile_bg };
            image.fill_rect(x, y, w as i32, h as i32, background);
            let border = if is_active { theme.accent } else { theme.panel_border };
            image.frame_rect(x, y, w as i32, h as i32, 1, border);
            let label = self.labels.get(index).map(|(_, label)| label.as_str()).unwrap_or("");
            let max_chars = ((w as i32 - 12) / 6).max(1) as usize;
            let title: String = format!("{id} {label}").chars().take(max_chars).collect();
            let text_color = if is_active { theme.selection_fg } else { theme.fg };
            image.text(x + 6, y + 6, &title, 1, text_color);
            if h >= 34 {
                let sub: String = label.chars().take(max_chars).collect();
                image.text(x + 6, y + 20, &sub, 1, theme.muted);
            }
        }
        if self.labels.is_empty() && height >= 40 {
            image.text(6, 24, "no windows", 1, theme.muted);
        }
        image
    }
}

#[derive(Clone, Debug, Default)]
pub struct Faces {
    pub entries: Vec<(String, String)>,
}

impl Faces {
    pub fn parse(text: &str) -> Self {
        let mut entries = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match line.split_once('<') {
                Some((name, rest)) => entries.push((
                    name.trim().trim_matches('"').to_string(),
                    rest.trim_end_matches('>').to_string(),
                )),
                None => entries.push((line.to_string(), String::new())),
            }
        }
        Self { entries }
    }

    pub fn render(&self, width: u32, height: u32) -> Image {
        self.render_with_theme(width, height, &Theme::default())
    }

    pub fn render_with_theme(&self, width: u32, height: u32, theme: &Theme) -> Image {
        use crate::canvas::Draw;
        let mut image = Image::filled(width, height, theme.bg);
        let cell = 48i32;
        let cols = (width as i32 / cell).max(1);
        for (index, (name, address)) in self.entries.iter().enumerate() {
            let x = (index as i32 % cols) * cell;
            let y = (index as i32 / cols) * cell + 16;
            if y + cell > height as i32 {
                break;
            }
            let bg = mix(theme.tile_bg, theme.accent, 20);
            image.fill_rect(x + 2, y + 2, cell - 4, cell - 4, bg);
            image.disc(x + cell / 2, y + cell / 2 - 4, 8, theme.accent);
            image.text(x + 3, y + cell - 14, name, 1, theme.fg);
            let _ = address;
        }
        image.text(4, 3, &format!("{} FACES", self.entries.len()), 1, theme.accent);
        image
    }
}

#[derive(Clone, Debug)]
pub struct ScreenLock {
    pub password_hash: u64,
    pub locked: bool,
    pub attempts: u32,
    pub max_attempts: u32,
}

impl ScreenLock {
    pub fn new(password: &str) -> Self {
        Self { password_hash: hash(password), locked: true, attempts: 0, max_attempts: 5 }
    }

    pub fn unlock(&mut self, password: &str) -> bool {
        if !self.locked {
            return true;
        }
        if hash(password) == self.password_hash {
            self.locked = false;
            self.attempts = 0;
            true
        } else {
            self.attempts += 1;
            false
        }
    }

    pub fn lock(&mut self) {
        self.locked = true;
        self.attempts = 0;
    }

    pub fn exhausted(&self) -> bool {
        self.attempts >= self.max_attempts
    }

    pub fn render(&self, width: u32, height: u32) -> Image {
        self.render_with_theme(width, height, &Theme::default())
    }

    pub fn render_with_theme(&self, width: u32, height: u32, theme: &Theme) -> Image {
        let mut image = Image::filled(width, height, theme.bg);
        let box_w = (width as i32).min(360);
        let box_h = 140;
        let x = (width as i32 - box_w) / 2;
        let y = (height as i32 - box_h) / 2;
        image.fill_rect(x, y, box_w, box_h, theme.dialog_bg);
        image.frame_rect(x, y, box_w, box_h, 1, theme.dialog_border);
        image.text(x + 16, y + 16, "SCREEN LOCKED", 2, theme.fg);
        image.text(x + 16, y + 48, "PASSWORD", 1, theme.muted);
        image.fill_rect(x + 16, y + 62, box_w - 32, 20, theme.input_bg);
        image.frame_rect(x + 16, y + 62, box_w - 32, 20, 1, theme.button_border);
        for index in 0..self.attempts.min(20) {
            image.disc(x + 26 + index as i32 * 8, y + 72, 2, theme.warning);
        }
        if self.exhausted() {
            image.text(x + 16, y + 96, "TOO MANY ATTEMPTS", 1, theme.error);
        }
        image
    }
}

fn hash(text: &str) -> u64 {
    let mut value = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        value ^= byte as u64;
        value = value.wrapping_mul(0x100_0000_01b3);
    }
    value
}

#[derive(Clone, Debug, Default)]
pub struct Keymap {
    pub map: BTreeMap<u32, char>,
}

impl Keymap {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut map = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split_whitespace();
            let code = fields.next().ok_or("missing key code")?;
            let key = fields.next().ok_or("missing key rune")?;
            let code = parse_code(code)?;
            let rune = parse_rune(key)?;
            map.insert(code, rune);
        }
        Ok(Self { map })
    }

    pub fn translate(&self, code: u32) -> Option<char> {
        self.map.get(&code).copied()
    }

    pub fn dump(&self) -> String {
        let mut out = String::new();
        for (code, rune) in &self.map {
            out.push_str(&format!("{code:#x} {rune}\n"));
        }
        out
    }
}

fn parse_code(text: &str) -> Result<u32, String> {
    if let Some(hex) = text.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).map_err(|_| format!("bad key code {text}"))
    } else {
        text.parse().map_err(|_| format!("bad key code {text}"))
    }
}

fn parse_rune(text: &str) -> Result<char, String> {
    let mut chars = text.chars();
    let ch = chars.next().ok_or("empty rune")?;
    if ch == '\\' {
        Ok(match chars.next() {
            Some('n') => '\n',
            Some('t') => '\t',
            Some(other) => other,
            None => return Err("dangling escape".into()),
        })
    } else {
        Ok(ch)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

/// `awd`-style automatic window placement: rows split the screen.
pub fn place_windows(screen: Rect, count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let rows = (count as f64).sqrt().ceil() as usize;
    let rows = rows.max(1);
    let per_row = count.div_ceil(rows);
    let mut out = Vec::with_capacity(count);
    let row_h = screen.h / rows as i32;
    for row in 0..rows {
        let y = screen.y + row as i32 * row_h;
        let h = if row + 1 == rows { screen.y + screen.h - y } else { row_h };
        for col in 0..per_row {
            if out.len() == count {
                break;
            }
            let w = screen.w / per_row as i32;
            let x = screen.x + col as i32 * w;
            let x1 = if col + 1 == per_row { screen.x + screen.w } else { x + w };
            out.push(Rect { x, y, w: x1 - x, h });
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct GView {
    pub image: Option<Image>,
    pub zoom: u32,
    pub offset: (i32, i32),
}

impl GView {
    pub fn open(image: Image) -> Self {
        Self { image: Some(image), zoom: 100, offset: (0, 0) }
    }

    pub fn zoom_by(&mut self, delta: i32) {
        self.zoom = (self.zoom as i32 + delta).clamp(10, 1600) as u32;
    }

    pub fn pan_by(&mut self, dx: i32, dy: i32) {
        self.offset = (self.offset.0 + dx, self.offset.1 + dy);
    }

    pub fn render(&self, width: u32, height: u32) -> Image {
        self.render_with_theme(width, height, &Theme::default())
    }

    pub fn render_with_theme(&self, width: u32, height: u32, theme: &Theme) -> Image {
        let mut canvas = Image::filled(width, height, theme.bg);
        if let Some(source) = &self.image {
            let scale = self.zoom as f32 / 100.0;
            let target_w = (source.width as f32 * scale).max(1.0) as u32;
            let target_h = (source.height as f32 * scale).max(1.0) as u32;
            let scaled =
                crate::ops::resample(source, target_w, target_h, crate::ops::Filter::Bilinear);
            canvas.blit(&scaled, self.offset.0, self.offset.1);
        }
        canvas.fill_rect(0, height as i32 - 14, width as i32, 14, theme.panel_bg);
        canvas.text(
            4,
            height as i32 - 11,
            &format!("{}%  {},{}", self.zoom, self.offset.0, self.offset.1),
            1,
            theme.fg,
        );
        canvas
    }
}

#[derive(Clone, Debug, Default)]
pub struct Series {
    pub name: String,
    pub points: Vec<(f64, f64)>,
    pub color: Rgba,
}

#[derive(Clone, Debug)]
pub struct Plot {
    pub title: String,
    pub x_label: String,
    pub y_label: String,
    pub series: Vec<Series>,
    pub x_range: Option<(f64, f64)>,
    pub y_range: Option<(f64, f64)>,
}

impl Default for Plot {
    fn default() -> Self {
        Self {
            title: String::new(),
            x_label: "x".into(),
            y_label: "y".into(),
            series: Vec::new(),
            x_range: None,
            y_range: None,
        }
    }
}

impl Plot {
    pub fn add(&mut self, series: Series) {
        self.series.push(series);
    }

    pub fn bounds(&self) -> ((f64, f64), (f64, f64)) {
        if let (Some(x), Some(y)) = (self.x_range, self.y_range) {
            return (x, y);
        }
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for series in &self.series {
            for (x, y) in &series.points {
                min_x = min_x.min(*x);
                max_x = max_x.max(*x);
                min_y = min_y.min(*y);
                max_y = max_y.max(*y);
            }
        }
        if !min_x.is_finite() || min_x == max_x {
            min_x = 0.0;
            max_x = 1.0;
        }
        if !min_y.is_finite() || min_y == max_y {
            min_y = 0.0;
            max_y = 1.0;
        }
        let pad_x = (max_x - min_x) * 0.05;
        let pad_y = (max_y - min_y) * 0.08;
        (
            self.x_range.unwrap_or((min_x - pad_x, max_x + pad_x)),
            self.y_range.unwrap_or((min_y - pad_y, max_y + pad_y)),
        )
    }

    pub fn render(&self, width: u32, height: u32) -> Image {
        self.render_with_theme(width, height, &Theme::default())
    }

    pub fn render_with_theme(&self, width: u32, height: u32, theme: &Theme) -> Image {
        let mut image = Image::filled(width, height, theme.bg);
        let margin = 36i32;
        let plot_rect = Rect {
            x: margin,
            y: 20,
            w: width as i32 - margin - 12,
            h: height as i32 - 20 - margin,
        };
        image.frame_rect(
            plot_rect.x,
            plot_rect.y,
            plot_rect.w,
            plot_rect.h,
            1,
            theme.graph_border,
        );
        if !self.title.is_empty() {
            image.text(8, 4, &self.title, 1, theme.fg);
        }
        let ((x0, x1), (y0, y1)) = self.bounds();
        for grid in 1..5 {
            let gx = plot_rect.x + plot_rect.w * grid / 5;
            let gy = plot_rect.y + plot_rect.h * grid / 5;
            image.fill_rect(gx, plot_rect.y, 1, plot_rect.h, theme.graph_grid);
            image.fill_rect(plot_rect.x, gy, plot_rect.w, 1, theme.graph_grid);
        }
        let map = |x: f64, y: f64| -> (i32, i32) {
            let px = plot_rect.x as f64 + (x - x0) / (x1 - x0) * plot_rect.w as f64;
            let py = plot_rect.y as f64 + (y1 - y) / (y1 - y0) * plot_rect.h as f64;
            (px.round() as i32, py.round() as i32)
        };
        for series in &self.series {
            for pair in series.points.windows(2) {
                let (ax, ay) = map(pair[0].0, pair[0].1);
                let (bx, by) = map(pair[1].0, pair[1].1);
                image.line(ax, ay, bx, by, series.color);
            }
        }
        image.text(
            plot_rect.x,
            height as i32 - 12,
            &format!("{} {x0:.2}..{x1:.2}", self.x_label),
            1,
            theme.fg,
        );
        image.text(4, 24, &self.y_label, 1, theme.fg);
        image
    }
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    pub plot: Plot,
}

impl Graph {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut plot = Plot::default();
        let mut current =
            Series { name: "data".into(), points: Vec::new(), color: Rgba::new(40, 90, 190) };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("title ") {
                plot.title = rest.trim().to_string();
                continue;
            }
            if let Some(rest) = line.strip_prefix("xrange ") {
                let (a, b) = rest.split_once("..").ok_or("bad xrange")?;
                plot.x_range = Some((
                    a.trim().parse().map_err(|_| "bad xrange")?,
                    b.trim().parse().map_err(|_| "bad xrange")?,
                ));
                continue;
            }
            if let Some(rest) = line.strip_prefix("yrange ") {
                let (a, b) = rest.split_once("..").ok_or("bad yrange")?;
                plot.y_range = Some((
                    a.trim().parse().map_err(|_| "bad yrange")?,
                    b.trim().parse().map_err(|_| "bad yrange")?,
                ));
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() >= 2 {
                let x: f64 = fields[0].parse().map_err(|_| "bad graph x")?;
                let y: f64 = fields[1].parse().map_err(|_| "bad graph y")?;
                current.points.push((x, y));
            }
        }
        if !current.points.is_empty() {
            plot.series.push(current);
        }
        Ok(Self { plot })
    }

    pub fn function(name: &str, x0: f64, x1: f64, samples: usize) -> Result<Series, String> {
        let function: fn(f64) -> f64 = match name {
            "sin" => f64::sin,
            "cos" => f64::cos,
            "tan" => f64::tan,
            "sqrt" => f64::sqrt,
            "exp" => f64::exp,
            "log" => f64::ln,
            "abs" => f64::abs,
            other => return Err(format!("unknown function {other}")),
        };
        let samples = samples.max(2);
        let mut points = Vec::with_capacity(samples);
        for index in 0..samples {
            let t = index as f64 / (samples - 1) as f64;
            let x = x0 + (x1 - x0) * t;
            points.push((x, function(x)));
        }
        Ok(Series { name: name.into(), points, color: Rgba::new(180, 40, 60) })
    }
}

#[derive(Copy, Clone, Debug)]
pub struct Star {
    pub ra: f64,
    pub dec: f64,
    pub magnitude: f32,
    pub name: &'static str,
}

pub const STARS: &[Star] = &[
    Star { ra: 101.287, dec: -16.716, magnitude: -1.46, name: "Sirius" },
    Star { ra: 95.988, dec: -52.696, magnitude: -0.72, name: "Canopus" },
    Star { ra: 219.902, dec: -60.834, magnitude: -0.27, name: "Rigil Kentaurus" },
    Star { ra: 213.915, dec: 19.182, magnitude: -0.05, name: "Arcturus" },
    Star { ra: 279.234, dec: 38.784, magnitude: 0.03, name: "Vega" },
    Star { ra: 78.634, dec: -8.202, magnitude: 0.13, name: "Rigel" },
    Star { ra: 88.792, dec: 7.407, magnitude: 0.42, name: "Betelgeuse" },
    Star { ra: 24.429, dec: -57.237, magnitude: 0.46, name: "Achernar" },
];

pub fn sky_image(width: u32, height: u32) -> Image {
    let mut image = Image::filled(width, height, Rgba::new(6, 8, 20));
    for star in STARS {
        let x = (star.ra / 360.0 * width as f64) as i32;
        let y = ((90.0 - star.dec) / 180.0 * height as f64) as i32;
        let radius = ((3.0 - star.magnitude).max(0.5) * 1.4) as i32;
        image.disc(x, y, radius, Rgba::new(240, 240, 210));
        image.text(x + 3, y, star.name, 1, Rgba::new(120, 140, 180));
    }
    for hour in 0..24 {
        let x = (hour as f64 / 24.0 * width as f64) as i32;
        image.fill_rect(x, 0, 1, height as i32, Rgba::new(16, 20, 40));
    }
    image
}

#[derive(Clone, Debug)]
pub struct Body {
    pub name: &'static str,
    pub ra: f64,
    pub dec: f64,
}

/// Very small circular-orbit ephemeris: enough to place the bodies on a
/// chart and in tests, not for navigation.
pub fn ephemeris(day: f64) -> Vec<Body> {
    let bodies = [
        ("Sun", 365.256, 0.0),
        ("Moon", 27.322, 0.0),
        ("Mercury", 87.969, 48.0),
        ("Venus", 224.701, 76.0),
        ("Mars", 686.980, 49.0),
        ("Jupiter", 4332.589, 100.0),
        ("Saturn", 10759.22, 113.0),
    ];
    bodies
        .iter()
        .map(|(name, period, phase)| {
            let angle = (day / period * 360.0 + phase).rem_euclid(360.0);
            Body { name, ra: angle, dec: (angle * 0.5).sin() * 23.4 }
        })
        .collect()
}

pub fn astro_image(day: f64, width: u32, height: u32) -> Image {
    let mut image = Image::filled(width, height, Rgba::new(10, 12, 26));
    for (hour, _) in (0..24).enumerate() {
        let x = (hour as f64 / 24.0 * width as f64) as i32;
        image.fill_rect(x, 0, 1, height as i32, Rgba::new(24, 30, 54));
    }
    for body in ephemeris(day) {
        let x = (body.ra / 360.0 * width as f64) as i32;
        let y = ((90.0 - body.dec) / 180.0 * height as f64) as i32;
        image.disc(x, y, 4, Rgba::new(240, 200, 100));
        image.text(x + 6, y - 3, body.name, 1, Rgba::WHITE);
    }
    image
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Projection {
    Equirectangular,
    Mercator,
    Orthographic,
}

pub fn project(projection: Projection, longitude: f64, latitude: f64) -> Option<(f64, f64)> {
    let lon = longitude.to_radians();
    let lat = latitude.to_radians();
    match projection {
        Projection::Equirectangular => Some((longitude / 360.0, (90.0 - latitude) / 180.0)),
        Projection::Mercator => {
            let y = (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln();
            Some((longitude / 360.0, (1.0 - y / std::f64::consts::PI) / 2.0))
        }
        Projection::Orthographic => {
            if lat.cos() * lon.cos() < 0.0 {
                None
            } else {
                Some((0.5 + lat.cos() * lon.sin() / 2.0, 0.5 - lat.sin() / 2.0))
            }
        }
    }
}

pub fn map_image(projection: Projection, width: u32, height: u32) -> Image {
    let mut image = Image::filled(width, height, Rgba::new(28, 46, 66));
    for latitude in (-60..=60).step_by(30) {
        for longitude in (0..360).step_by(2) {
            if let Some((x, y)) = project(projection, longitude as f64, latitude as f64) {
                image.set(
                    (x * width as f64) as u32,
                    (y * height as f64) as u32,
                    Rgba::new(60, 90, 120),
                );
            }
        }
    }
    for longitude in (0..360).step_by(30) {
        for latitude in (-80..=80).step_by(2) {
            if let Some((x, y)) = project(projection, longitude as f64, latitude as f64) {
                image.set(
                    (x * width as f64) as u32,
                    (y * height as f64) as u32,
                    Rgba::new(60, 90, 120),
                );
            }
        }
    }
    for (name, lon, lat) in [("EQ", 0.0, 0.0), ("NY", -74.0, 40.7), ("TOKYO", 139.7, 35.7)] {
        if let Some((x, y)) = project(projection, lon, lat) {
            let px = (x * width as f64) as i32;
            let py = (y * height as f64) as i32;
            image.disc(px, py, 3, Rgba::new(240, 200, 90));
            image.text(px + 4, py, name, 1, Rgba::WHITE);
        }
    }
    image
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Style {
    Normal,
    Heading(u8),
    Bold,
    Italic,
    Link,
    Pre,
}

#[derive(Clone, Debug)]
pub struct TextBox {
    pub x: i32,
    pub y: i32,
    pub text: String,
    pub style: Style,
    pub href: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Document {
    pub title: String,
    pub boxes: Vec<TextBox>,
    pub links: Vec<(String, String)>,
    pub background: Rgba,
}

impl Document {
    pub fn height(&self) -> i32 {
        self.boxes.last().map_or(0, |text_box| text_box.y + 12)
    }

    pub fn render(&self, width: u32, height: u32) -> Image {
        let mut image = Image::filled(width, height, self.background);
        for text_box in &self.boxes {
            let color = match text_box.style {
                Style::Heading(_) => Rgba::BLACK,
                Style::Link => Rgba::new(30, 70, 190),
                Style::Pre => Rgba::new(40, 40, 40),
                _ => Rgba::new(20, 20, 24),
            };
            let scale = match text_box.style {
                Style::Heading(1) => 3,
                Style::Heading(2) => 2,
                _ => 1,
            };
            image.text(text_box.x, text_box.y, &text_box.text, scale, color);
            if text_box.style == Style::Link {
                image.fill_rect(
                    text_box.x,
                    text_box.y + 8,
                    text_width(&text_box.text, 1),
                    1,
                    color,
                );
            }
        }
        image
    }
}

impl TextBox {
    fn new(x: i32, y: i32, text: String, style: Style) -> Self {
        Self { x, y, text, style, href: None }
    }
}

pub fn layout_html(html: &str, width: u32) -> Document {
    let mut document = Document { background: Rgba::WHITE, ..Document::default() };
    let mut y = 6i32;
    let mut x = 6i32;
    let mut style = Style::Normal;
    let mut href: Option<String> = None;
    let mut in_title = false;
    let mut in_style_tag = false;
    let mut in_script = false;
    let mut in_pre = false;
    let mut list_item = false;
    let mut tokens = tokenize_html(html);
    let mut paragraph = String::new();
    let flush = |document: &mut Document,
                 paragraph: &mut String,
                 x: &mut i32,
                 y: &mut i32,
                 style: Style| {
        if paragraph.trim().is_empty() {
            paragraph.clear();
            return;
        }
        let max_chars = ((width as i32 - *x - 6) / 6).max(8) as usize;
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if line.len() + word.len() + 1 > max_chars && !line.is_empty() {
                document.boxes.push(TextBox::new(*x, *y, line.clone(), style));
                *y += 11;
                line.clear();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        if !line.is_empty() {
            document.boxes.push(TextBox::new(*x, *y, line, style));
            *y += 11;
        }
        paragraph.clear();
        let _ = x;
    };
    for token in tokens.drain(..) {
        match token {
            HtmlToken::Text(text) => {
                if in_style_tag || in_script {
                    continue;
                }
                if in_title {
                    document.title.push_str(text.trim());
                    document.title.push(' ');
                } else if in_pre {
                    for line in text.split('\n') {
                        document.boxes.push(TextBox::new(6, y, line.to_string(), Style::Pre));
                        y += 10;
                    }
                } else {
                    paragraph.push_str(&text);
                }
            }
            HtmlToken::Open(name, attributes) => {
                match name.as_str() {
                    "title" => in_title = true,
                    "style" => in_style_tag = true,
                    "script" => in_script = true,
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                        let level = name[1..].parse().unwrap_or(1);
                        style = Style::Heading(level);
                        y += 4;
                    }
                    "p" | "div" => {
                        flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                        y += 2;
                    }
                    "br" => {
                        flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                    }
                    "b" | "strong" => style = Style::Bold,
                    "i" | "em" => style = Style::Italic,
                    "pre" => {
                        flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                        in_pre = true;
                        style = Style::Pre;
                    }
                    "a" => {
                        flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                        href = attributes.get("href").cloned();
                        style = Style::Link;
                    }
                    "li" => {
                        flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                        list_item = true;
                        x = 18;
                    }
                    "ul" | "ol" => {
                        flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                    }
                    "body" => {
                        if let Some(color) =
                            attributes.get("bgcolor").and_then(|value| parse_color(value))
                        {
                            document.background = color;
                        }
                    }
                    _ => {}
                }
                if list_item && name == "li" {
                    paragraph.push_str("* ");
                    list_item = false;
                }
            }
            HtmlToken::Close(name) => match name.as_str() {
                "title" => {
                    in_title = false;
                    document.title = document.title.trim().to_string();
                }
                "style" => in_style_tag = false,
                "script" => in_script = false,
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" => {
                    flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                    style = Style::Normal;
                    y += 4;
                }
                "b" | "strong" | "i" | "em" | "a" => {
                    flush(&mut document, &mut paragraph, &mut x, &mut y, style);
                    style = Style::Normal;
                    if let Some(target) = href.take() {
                        document.links.push((target, String::new()));
                    }
                }
                "pre" => {
                    in_pre = false;
                    style = Style::Normal;
                    y += 4;
                }
                "ul" | "ol" => {
                    x = 6;
                    y += 4;
                }
                _ => {}
            },
        }
    }
    flush(&mut document, &mut paragraph, &mut x, &mut y, style);
    document
}

fn parse_color(value: &str) -> Option<Rgba> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix('#')
        && hex.len() == 6
    {
        return Some(Rgba::new(
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ));
    }
    Some(match value.to_ascii_lowercase().as_str() {
        "white" => Rgba::WHITE,
        "black" => Rgba::BLACK,
        "grey" | "gray" => Rgba::GREY,
        "red" => Rgba::RED,
        "green" => Rgba::GREEN,
        "blue" => Rgba::BLUE,
        _ => return None,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HtmlToken {
    Text(String),
    Open(String, BTreeMap<String, String>),
    Close(String),
}

pub fn tokenize_html(html: &str) -> Vec<HtmlToken> {
    let mut emitter = html5gum::DefaultEmitter::<()>::default();
    emitter.naively_switch_states(true);
    let tokenizer = html5gum::Tokenizer::new_with_emitter(html, emitter);
    let mut tokens = Vec::new();
    for token in tokenizer.flatten() {
        match token {
            html5gum::Token::StartTag(tag) => {
                let name = String::from_utf8_lossy(tag.name.as_ref()).to_ascii_lowercase();
                let attributes = tag
                    .attributes
                    .into_iter()
                    .map(|(key, value)| {
                        (
                            String::from_utf8_lossy(key.as_ref()).to_ascii_lowercase(),
                            String::from_utf8_lossy(value.value.as_ref()).into_owned(),
                        )
                    })
                    .collect();
                tokens.push(HtmlToken::Open(name, attributes));
            }
            html5gum::Token::EndTag(tag) => {
                tokens.push(HtmlToken::Close(
                    String::from_utf8_lossy(tag.name.as_ref()).to_ascii_lowercase(),
                ));
            }
            html5gum::Token::String(text) => {
                tokens.push(HtmlToken::Text(
                    String::from_utf8_lossy(text.value.as_ref()).into_owned(),
                ));
            }
            html5gum::Token::Comment(_)
            | html5gum::Token::Doctype(_)
            | html5gum::Token::ProcessingInstruction(_)
            | html5gum::Token::Error(_) => {}
        }
    }
    tokens
}

pub fn awd_image(screen: Rect, count: usize, width: u32, height: u32) -> Image {
    let mut image = Image::filled(width, height, Rgba::new(40, 44, 52));
    let scale_x = width as f32 / screen.w as f32;
    let scale_y = height as f32 / screen.h as f32;
    for (index, rect) in place_windows(screen, count).iter().enumerate() {
        let x = (rect.x as f32 * scale_x) as i32;
        let y = (rect.y as f32 * scale_y) as i32;
        let w = (rect.w as f32 * scale_x) as i32;
        let h = (rect.h as f32 * scale_y) as i32;
        let shade = 60 + (index as u8 * 17) % 120;
        image.fill_rect(x + 2, y + 2, w - 4, h - 4, Rgba::new(shade, shade / 2 + 40, 90));
        image.frame_rect(x + 2, y + 2, w - 4, h - 4, 1, Rgba::new(180, 190, 210));
    }
    image
}

#[cfg(test)]
mod tests {
    use super::{
        Faces, GView, Graph, HtmlToken, Keymap, Lens, Mclock, Page, PageViewer, Plot, Projection,
        Rect, ScreenLock, Series, Style, SwapStat, SysStat, WinWatch, clock_image, layout_html,
        map_image, place_windows, project, sky_image, stats_image, stats_image_with_theme,
        tokenize_html,
    };
    use crate::pixel::{Image, Rgba};

    #[test]
    fn clocks_render_and_time_zones_shift() {
        assert_eq!(clock_image(12, 0, 0, 96).width, 96);
        let clock = Mclock::new(&[("UTC", 0), ("EST", -5)], 23, 30, 0);
        assert_eq!(clock.local_time(0), (23, 30, 0));
        assert_eq!(clock.local_time(-5), (18, 30, 0));
        assert_eq!(clock.local_time(2), (1, 30, 0));
        assert_eq!(clock.render(200, 100).width, 200);
    }

    #[test]
    fn lens_magnifies_around_the_tracked_point() {
        let mut source = Image::new(40, 40);
        source.set(20, 20, Rgba::RED);
        let mut lens = Lens::new(4);
        lens.track(20, 20);
        let magnified = lens.magnify(&source);
        assert_eq!((magnified.width, magnified.height), (96, 96));
        assert_eq!(magnified.pixel(47, 47), Rgba::RED);
    }

    #[test]
    fn page_viewer_navigation_and_zoom() {
        let mut viewer = PageViewer::new(vec![
            Page { title: "one".into(), body: "first page\nbody".into() },
            Page { title: "two".into(), body: "second".into() },
        ]);
        assert!(viewer.next_page());
        assert_eq!(viewer.current, 1);
        assert!(!viewer.next_page());
        assert!(viewer.previous_page());
        viewer.zoom_in();
        assert_eq!(viewer.zoom, 125);
        viewer.fit();
        assert_eq!(viewer.zoom, 100);
        viewer.pan_by(4, 5);
        assert_eq!(viewer.pan, (4, 5));
        assert_eq!(viewer.render(200, 200).width, 200);
    }

    #[test]
    fn sysstat_and_swap_parse_and_graph() {
        let text = "100 10 50 840 1 2 3 4 5 6\n200 0 100 700 0 0 0 0 0 0\n";
        let stat = SysStat::parse(text).unwrap();
        assert_eq!(stat.cpus.len(), 2);
        let busy = stat.busy(0).unwrap();
        assert!((busy - 0.16).abs() < 0.001);
        assert!((stat.aggregate_busy() - (0.16 + 0.3) / 2.0).abs() < 0.001);
        assert!(SysStat::parse("1 2 3").is_err());
        let swap = SwapStat::parse("total 1000\nused 250\n").unwrap();
        assert_eq!(swap.fraction(), 0.25);
        assert!(SwapStat::parse("nothing").is_err());
        assert_eq!(stats_image(&stat, &swap, 240, 120).width, 240);

        let light = crate::theme::Theme::preset(r9_desktop_config::Preset::Plan9Classic);
        let dark = crate::theme::Theme::preset(r9_desktop_config::Preset::Dark);
        assert_eq!(stats_image_with_theme(&stat, &swap, 240, 120, &light).pixel(0, 0), light.bg);
        assert_eq!(stats_image_with_theme(&stat, &swap, 240, 120, &dark).pixel(0, 0), dark.bg);

        let flags = crate::viewers::StatsFlags::default();
        let mut history = crate::viewers::StatsHistory::with_theme(flags, light);
        history.observe(&stat, &swap, None, 1.0);
        history.observe(&stat, &swap, None, 1.0);
        assert_eq!(history.render(240, 120).pixel(0, 0), light.bg);
        let palette = r9_desktop_config::Palette::preset(r9_desktop_config::Preset::Dark);
        let mut custom = r9_desktop_config::DesktopSettings::default();
        custom.theme.preset = r9_desktop_config::Preset::Dark;
        let resolved = r9_desktop_config::resolve(&custom);
        assert_eq!(crate::theme::Theme::from_resolved(&resolved).bg, dark.bg);
        assert_eq!(palette.get(r9_desktop_config::ColorRole::WindowBg).r, 0x22);
        history.set_theme(crate::theme::Theme::from_resolved(&resolved));
        assert_eq!(history.render(240, 120).pixel(0, 0), dark.bg);
    }

    #[test]
    fn winwatch_faces_and_screenlock() {
        let watch = WinWatch::parse("3\tacme\n4\tterm\n");
        assert_eq!(watch.labels.len(), 2);
        assert_eq!(watch.labels[0].1, "acme");
        assert_eq!(watch.render(180, 80, Some(3)).width, 180);
        let faces = Faces::parse("Alice <alice@example>\nBob\n");
        assert_eq!(faces.entries.len(), 2);
        assert_eq!(faces.entries[0].1, "alice@example");
        assert_eq!(faces.render(200, 100).width, 200);
        let mut lock = ScreenLock::new("secret");
        assert!(lock.locked);
        assert!(!lock.unlock("wrong"));
        assert!(lock.unlock("secret"));
        assert!(!lock.locked);
        lock.lock();
        assert!(lock.locked);
    }

    #[test]
    fn keymaps_parse_and_dump() {
        let map = Keymap::parse("0x1e a\n0x30 b\n0x39 \\n").unwrap();
        assert_eq!(map.translate(0x1e), Some('a'));
        assert_eq!(map.translate(0x39), Some('\n'));
        assert!(Keymap::parse("bad").is_err());
        assert!(map.dump().contains("30"));
    }

    #[test]
    fn awd_places_non_overlapping_windows() {
        let screen = Rect { x: 0, y: 0, w: 800, h: 600 };
        let rects = place_windows(screen, 5);
        assert_eq!(rects.len(), 5);
        for (index, rect) in rects.iter().enumerate() {
            assert!(rect.x >= 0 && rect.y >= 0);
            assert!(rect.x + rect.w <= 800 && rect.y + rect.h <= 600);
            for other in &rects[index + 1..] {
                assert!(!rect.intersects(other));
            }
        }
    }

    #[test]
    fn plots_graphs_and_views_render() {
        let mut plot = Plot { title: "test".into(), ..Plot::default() };
        plot.add(Series {
            name: "line".into(),
            points: vec![(0.0, 1.0), (1.0, 3.0), (2.0, 2.0)],
            color: Rgba::BLUE,
        });
        assert_eq!(plot.render(240, 160).width, 240);
        let graph = Graph::parse("title demo\nxrange 0..10\n0 0\n5 5\n10 0\n").unwrap();
        assert_eq!(graph.plot.series.len(), 1);
        assert_eq!(graph.plot.title, "demo");
        assert!(Graph::function("sin", 0.0, std::f64::consts::TAU, 32).is_ok());
        assert!(Graph::function("nope", 0.0, 1.0, 4).is_err());
        let view = GView::open(Image::filled(10, 10, Rgba::GREEN));
        assert_eq!(view.render(100, 80).width, 100);
    }

    #[test]
    fn projections_sky_and_maps_work() {
        assert!(project(Projection::Equirectangular, 0.0, 0.0).is_some());
        assert!(project(Projection::Mercator, 0.0, 80.0).is_some());
        assert!(project(Projection::Orthographic, 180.0, 0.0).is_none());
        assert_eq!(sky_image(320, 180).width, 320);
        assert_eq!(map_image(Projection::Mercator, 320, 180).width, 320);
    }

    #[test]
    fn html_quoted_attributes_comments_and_entities_parse() {
        let tokens =
            tokenize_html("<!-- <p>hidden</p> --><a href=\"/x?a=1&b=2\" title=\"a > b\">link</a>");
        assert!(matches!(&tokens[0], HtmlToken::Open(name, _) if name == "a"));
        let HtmlToken::Open(_, attributes) = &tokens[0] else { panic!("no tag") };
        assert_eq!(attributes.get("href").map(String::as_str), Some("/x?a=1&b=2"));
        assert_eq!(attributes.get("title").map(String::as_str), Some("a > b"));
        assert_eq!(tokens[1], HtmlToken::Text("link".into()));
        assert!(
            !tokens
                .iter()
                .any(|token| matches!(token, HtmlToken::Text(text) if text.contains("hidden")))
        );
        let document = layout_html("<p>&mdash; &copy; &#x2603; &amp;</p>", 400);
        let text: String = document.boxes.iter().map(|text_box| text_box.text.as_str()).collect();
        assert!(
            text.contains('—') && text.contains('©') && text.contains('☃') && text.contains('&')
        );
    }

    #[test]
    fn html_script_and_style_text_is_skipped() {
        let html = "<script>document.write('<p>no</p>')</script>\
            <style>p { color: red }</style><p>yes</p>";
        let document = layout_html(html, 300);
        let text: String = document.boxes.iter().map(|text_box| text_box.text.as_str()).collect();
        assert!(text.contains("yes"));
        assert!(!text.contains("document.write") && !text.contains("color"));
        let tokens = tokenize_html("<script>if (a < b) {}</script><p>x</p>");
        assert!(matches!(&tokens[0], HtmlToken::Open(name, _) if name == "script"));
        assert!(
            tokens.iter().any(|token| matches!(token, HtmlToken::Close(name) if name == "script"))
        );
        assert!(
            tokens
                .iter()
                .any(|token| matches!(token, HtmlToken::Text(text) if text.contains("a < b")))
        );
    }

    #[test]
    fn html_layout_produces_headings_links_and_wrapped_text() {
        let html = "<html><head><title>R9</title></head><body bgcolor=\"#ffffff\">\
            <h1>Heading</h1><p>Some long paragraph that should wrap across the available width \
            of the page nicely.</p><a href=\"/docs\">link text</a><pre>pre  text\nline two</pre></body></html>";
        let document = layout_html(html, 160);
        assert_eq!(document.title, "R9");
        assert!(document.boxes.iter().any(|text_box| text_box.style == Style::Heading(1)));
        assert!(document.links.iter().any(|(href, _)| href == "/docs"));
        assert!(document.boxes.iter().any(|text_box| text_box.text.contains("paragraph")));
        assert!(
            document
                .boxes
                .iter()
                .all(|text_box| text_box.x + crate::canvas::text_width(&text_box.text, 1) <= 240)
        );
        assert_eq!(document.render(200, document.height().max(40) as u32).width, 200);
    }
}
