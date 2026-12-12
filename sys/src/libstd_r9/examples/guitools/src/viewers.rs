//! Desktop accessories and viewers: clocks, magnifier, page and image
//! viewers, system statistics, window and mail watchers, screen lock,
//! keyboard maps, window placement, plotting and the HTML layout core.

use std::collections::BTreeMap;

use crate::canvas::{Draw, text_width};
use crate::pixel::{Image, Rgba};

pub fn clock_image(hour: u32, minute: u32, second: u32, size: u32) -> Image {
    let size = size.max(32);
    let mut image = Image::filled(size, size, Rgba::new(238, 232, 218));
    let center = (size / 2) as i32;
    let radius = center - 4;
    image.circle(center, center, radius, 2, Rgba::BLACK);
    for tick in 0..12 {
        let angle = tick as f32 * 30.0_f32.to_radians();
        let inner = radius as f32 - if tick % 3 == 0 { 10.0 } else { 5.0 };
        image.line(
            center + (angle.sin() * inner) as i32,
            center - (angle.cos() * inner) as i32,
            center + (angle.sin() * radius as f32) as i32,
            center - (angle.cos() * radius as f32) as i32,
            Rgba::BLACK,
        );
    }
    let hand = |degrees: f32, length: f32| -> (i32, i32) {
        let angle = degrees.to_radians();
        (center + (angle.sin() * length) as i32, center - (angle.cos() * length) as i32)
    };
    let hour_angle = (hour % 12) as f32 * 30.0 + minute as f32 * 0.5;
    let (hx, hy) = hand(hour_angle, radius as f32 * 0.5);
    image.thick_line(center, center, hx, hy, 4, Rgba::BLACK);
    let (mx, my) = hand(minute as f32 * 6.0 + second as f32 * 0.1, radius as f32 * 0.75);
    image.thick_line(center, center, mx, my, 2, Rgba::BLACK);
    let (sx, sy) = hand(second as f32 * 6.0, radius as f32 * 0.85);
    image.line(center, center, sx, sy, Rgba::RED);
    image.disc(center, center, 3, Rgba::BLACK);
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
        let mut image = Image::filled(width, height, Rgba::new(24, 28, 36));
        let cell_h = (height as i32 / self.zones.len().max(1) as i32).max(28);
        for (index, (name, offset)) in self.zones.iter().enumerate() {
            let (hour, minute, second) = self.local_time(*offset);
            let y = 8 + index as i32 * cell_h;
            image.text(8, y, name, 1, Rgba::new(150, 180, 220));
            image.text(8, y + 12, &format!("{hour:02}:{minute:02}:{second:02}"), 2, Rgba::WHITE);
            if y + cell_h < height as i32 {
                image.fill_rect(8, y + cell_h - 6, width as i32 - 16, 1, Rgba::new(60, 70, 90));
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
}

impl Lens {
    pub fn new(zoom: u32) -> Self {
        Self { zoom: zoom.clamp(1, 16), center: (0, 0), size: (96, 96) }
    }

    pub fn track(&mut self, x: i32, y: i32) {
        self.center = (x, y);
    }

    /// Magnify `source` around the tracked point.
    pub fn magnify(&self, source: &Image) -> Image {
        let (width, height) = self.size;
        let mut out = Image::new(width, height);
        let zoom = self.zoom as i32;
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let sx = self.center.0 + (x - width as i32 / 2) / zoom;
                let sy = self.center.1 + (y - height as i32 / 2) / zoom;
                if sx >= 0 && sy >= 0 && (sx as u32) < source.width && (sy as u32) < source.height {
                    out.set(x as u32, y as u32, source.pixel(sx as u32, sy as u32));
                }
            }
        }
        use crate::canvas::Draw;
        for x in (0..width as i32).step_by(zoom as usize) {
            out.fill_rect(x, 0, 1, height as i32, Rgba::new(0, 0, 0).with_alpha(40));
        }
        for y in (0..height as i32).step_by(zoom as usize) {
            out.fill_rect(0, y, width as i32, 1, Rgba::new(0, 0, 0).with_alpha(40));
        }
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
        let mut image = Image::filled(width, height, Rgba::new(60, 64, 72));
        let page = self.current_page();
        let margin = 24;
        let page_rect = (margin, margin, width as i32 - margin * 2, height as i32 - margin * 2);
        image.fill_rect(page_rect.0, page_rect.1, page_rect.2, page_rect.3, Rgba::WHITE);
        if let Some(page) = page {
            image.text(page_rect.0 + 8, page_rect.1 + 8, &page.title, 2, Rgba::BLACK);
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
                    Rgba::new(40, 40, 44),
                );
                y += 10;
            }
        }
        image.fill_rect(0, height as i32 - 16, width as i32, 16, Rgba::new(20, 22, 28));
        image.text(
            8,
            height as i32 - 13,
            &format!("{}/{}  {}%  {:?}", self.current + 1, self.pages.len(), self.zoom, self.mode),
            1,
            Rgba::WHITE,
        );
        image
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SysStat {
    pub cpus: Vec<[u64; 10]>,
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
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SwapStat {
    pub used: u64,
    pub total: u64,
}

impl SwapStat {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut swap = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("used") {
                swap.used = rest
                    .trim_start_matches([' ', '='])
                    .trim()
                    .parse()
                    .map_err(|_| "bad swap used")?;
            } else if let Some(rest) = line.strip_prefix("total") {
                swap.total = rest
                    .trim_start_matches([' ', '='])
                    .trim()
                    .parse()
                    .map_err(|_| "bad swap total")?;
            } else if let Ok(value) = line.parse::<u64>() {
                if swap.total == 0 {
                    swap.total = value;
                } else {
                    swap.used = value;
                }
            }
        }
        if swap.total == 0 {
            return Err("no swap total".into());
        }
        Ok(swap)
    }

    pub fn fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { self.used as f32 / self.total as f32 }
    }
}

pub fn stats_image(sys: &SysStat, swap: &SwapStat, width: u32, height: u32) -> Image {
    let mut image = Image::filled(width, height, Rgba::new(16, 20, 24));
    image.text(8, 6, "CPU", 1, Rgba::WHITE);
    let graph_top = 20;
    let graph_height = (height as i32 - 44).max(10);
    for (index, cpu) in sys.cpus.iter().enumerate() {
        let busy = sys.busy(index).unwrap_or(0.0);
        let y = graph_top + index as i32 * (graph_height / sys.cpus.len().max(1) as i32);
        image.fill_rect(8, y, width as i32 - 16, 8, Rgba::new(40, 44, 50));
        image.fill_rect(
            8,
            y,
            ((width as i32 - 16) as f32 * busy) as i32,
            8,
            Rgba::new(80, 200, 120),
        );
        image.text(
            12,
            y + 10,
            &format!("cpu{index} {:.0}%", busy * 100.0),
            1,
            Rgba::new(180, 200, 220),
        );
        let _ = cpu;
    }
    let swap_y = height as i32 - 22;
    image.text(8, swap_y - 10, &format!("swap {:.0}%", swap.fraction() * 100.0), 1, Rgba::WHITE);
    image.fill_rect(8, swap_y, width as i32 - 16, 6, Rgba::new(60, 40, 40));
    image.fill_rect(
        8,
        swap_y,
        ((width as i32 - 16) as f32 * swap.fraction()) as i32,
        6,
        Rgba::new(220, 120, 80),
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
        let mut image = Image::filled(width, height, Rgba::new(30, 34, 40));
        image.text(6, 5, "WINDOWS", 1, Rgba::new(160, 180, 210));
        let mut y = 20;
        for (id, label) in &self.labels {
            if y + 12 > height as i32 {
                break;
            }
            if active == Some(*id) {
                image.fill_rect(4, y - 2, width as i32 - 8, 13, Rgba::new(70, 100, 150));
            }
            image.text(8, y, &format!("{id} {label}"), 1, Rgba::WHITE);
            y += 14;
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
        use crate::canvas::Draw;
        let mut image = Image::filled(width, height, Rgba::new(26, 26, 32));
        let cell = 48i32;
        let cols = (width as i32 / cell).max(1);
        for (index, (name, address)) in self.entries.iter().enumerate() {
            let x = (index as i32 % cols) * cell;
            let y = (index as i32 / cols) * cell + 16;
            if y + cell > height as i32 {
                break;
            }
            let hue = (index * 53) % 255;
            image.fill_rect(x + 2, y + 2, cell - 4, cell - 4, Rgba::new(80, hue as u8, 140));
            image.disc(x + cell / 2, y + cell / 2 - 4, 8, Rgba::new(230, 220, 200));
            image.text(x + 3, y + cell - 14, name, 1, Rgba::WHITE);
            let _ = address;
        }
        image.text(4, 3, &format!("{} FACES", self.entries.len()), 1, Rgba::new(160, 180, 210));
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
        let mut image = Image::filled(width, height, Rgba::new(8, 10, 18));
        let box_w = (width as i32).min(360);
        let box_h = 140;
        let x = (width as i32 - box_w) / 2;
        let y = (height as i32 - box_h) / 2;
        image.fill_rect(x, y, box_w, box_h, Rgba::new(28, 32, 44));
        image.frame_rect(x, y, box_w, box_h, 1, Rgba::new(80, 100, 140));
        image.text(x + 16, y + 16, "SCREEN LOCKED", 2, Rgba::WHITE);
        image.text(x + 16, y + 48, "PASSWORD", 1, Rgba::new(150, 170, 200));
        image.fill_rect(x + 16, y + 62, box_w - 32, 20, Rgba::new(12, 14, 20));
        for index in 0..self.attempts.min(20) {
            image.disc(x + 26 + index as i32 * 8, y + 72, 2, Rgba::new(220, 180, 90));
        }
        if self.exhausted() {
            image.text(x + 16, y + 96, "TOO MANY ATTEMPTS", 1, Rgba::RED);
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
        let mut canvas = Image::filled(width, height, Rgba::new(24, 24, 28));
        if let Some(source) = &self.image {
            let scale = self.zoom as f32 / 100.0;
            let target_w = (source.width as f32 * scale).max(1.0) as u32;
            let target_h = (source.height as f32 * scale).max(1.0) as u32;
            let scaled =
                crate::ops::resample(source, target_w, target_h, crate::ops::Filter::Bilinear);
            canvas.blit(&scaled, self.offset.0, self.offset.1);
        }
        canvas.fill_rect(0, height as i32 - 14, width as i32, 14, Rgba::new(12, 14, 18));
        canvas.text(
            4,
            height as i32 - 11,
            &format!("{}%  {},{}", self.zoom, self.offset.0, self.offset.1),
            1,
            Rgba::WHITE,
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
        let mut image = Image::filled(width, height, Rgba::new(250, 250, 246));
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
            Rgba::new(60, 60, 60),
        );
        if !self.title.is_empty() {
            image.text(8, 4, &self.title, 1, Rgba::BLACK);
        }
        let ((x0, x1), (y0, y1)) = self.bounds();
        for grid in 1..5 {
            let gx = plot_rect.x + plot_rect.w * grid / 5;
            let gy = plot_rect.y + plot_rect.h * grid / 5;
            image.fill_rect(gx, plot_rect.y, 1, plot_rect.h, Rgba::new(210, 210, 205));
            image.fill_rect(plot_rect.x, gy, plot_rect.w, 1, Rgba::new(210, 210, 205));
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
            Rgba::BLACK,
        );
        image.text(4, 24, &self.y_label, 1, Rgba::BLACK);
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
        map_image, place_windows, project, sky_image, stats_image, tokenize_html,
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
