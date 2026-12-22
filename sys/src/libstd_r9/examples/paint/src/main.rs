//! `paint`: interactive `r9-draw` bitmap painter.  The pure engine lives in
//! `lib.rs` (`canvas`/`codec`); this file only drives the rio window.

#![forbid(unsafe_code)]

use std::sync::mpsc;

use paint::canvas::{
    Canvas, DEFAULT_HEIGHT, DEFAULT_WIDTH, PALETTE, PALETTE_HEIGHT, Rgba, Tool, clamp_radius,
    clamp_zoom, palette_swatch_at, palette_swatch_bounds,
};
use paint::codec;
use r9_draw::display::{Display, FsDrawTransport};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{BUTTON_1, BUTTON_2, BUTTON_3, Keyboardctl, MouseEvent, Mousectl};
use r9_draw::menu::{Menu, MenuEvent, MenuHit, MenuPaint};

const MENU_ITEMS: &[&str] =
    &["brush", "line", "rect", "fill", "size +", "size -", "undo", "redo", "clear", "save", "exit"];

struct Options {
    width: u32,
    height: u32,
    file: Option<String>,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut opts = Options { width: DEFAULT_WIDTH, height: DEFAULT_HEIGHT, file: None };
    let mut iter = args.peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-w" => {
                let value = iter.next().ok_or_else(|| "-w needs a width".to_string())?;
                opts.width = value.parse().map_err(|_| format!("bad width {value}"))?;
            }
            "-h" => {
                let value = iter.next().ok_or_else(|| "-h needs a height".to_string())?;
                opts.height = value.parse().map_err(|_| format!("bad height {value}"))?;
            }
            _ if arg.starts_with('-') && arg.len() > 1 => {
                return Err(format!("unknown option {arg}"));
            }
            _ => {
                if opts.file.is_some() {
                    return Err("only one input file may be given".into());
                }
                opts.file = Some(arg);
            }
        }
    }
    Ok(opts)
}

enum Drag {
    Noop,
    Brush { last: (i32, i32), color: Rgba },
    Shape { base: Vec<Rgba>, start: (i32, i32), tool: Tool },
}

struct App {
    canvas: Canvas,
    tool: Tool,
    color: Rgba,
    radius: i32,
    zoom: i32,
    pan: (i32, i32),
    menu: Menu,
    path: Option<String>,
    status: String,
    drag: Option<Drag>,
    pan_drag: Option<Point>,
}

impl App {
    fn new(canvas: Canvas, path: Option<String>) -> Self {
        Self {
            canvas,
            tool: Tool::Brush,
            color: Rgba::BLACK,
            radius: 2,
            zoom: 1,
            pan: (0, 0),
            menu: Menu::new(MENU_ITEMS),
            path,
            status: String::new(),
            drag: None,
            pan_drag: None,
        }
    }

    fn to_canvas(&self, local: Point) -> (i32, i32) {
        (
            (local.x - self.pan.0).div_euclid(self.zoom),
            (local.y - self.pan.1).div_euclid(self.zoom),
        )
    }

    fn save(&mut self) {
        let path = self.path.clone().unwrap_or_else(|| "paint.png".to_string());
        self.status = match codec::save(&path, &self.canvas) {
            Ok(()) => format!("saved {path}"),
            Err(e) => format!("save failed: {e}"),
        };
    }

    fn zoom_by(&mut self, delta: i32, focus: Point) {
        let old = self.zoom;
        let new = clamp_zoom(old + delta);
        if new == old {
            return;
        }
        let cx = (focus.x - self.pan.0).div_euclid(old);
        let cy = (focus.y - self.pan.1).div_euclid(old);
        self.zoom = new;
        self.pan = (focus.x - cx * new, focus.y - cy * new);
    }

    fn apply_shape(&mut self, base: Vec<Rgba>, start: (i32, i32), end: (i32, i32), tool: Tool) {
        self.canvas.replace_pixels(base);
        match tool {
            Tool::Line => self.canvas.stroke_line(start.0, start.1, end.0, end.1, self.color),
            Tool::Rect => self.canvas.stroke_rect(start.0, start.1, end.0, end.1, self.color),
            Tool::Circle => {
                let dx = i64::from(end.0) - i64::from(start.0);
                let dy = i64::from(end.1) - i64::from(start.1);
                let dist2 = dx * dx + dy * dy;
                let mut radius = 0i64;
                while (radius + 1) * (radius + 1) <= dist2 {
                    radius += 1;
                }
                self.canvas.stroke_circle(start.0, start.1, radius as i32, self.color);
            }
            _ => {}
        }
    }

    fn menu_action(&mut self, item: usize) -> bool {
        match item {
            0 => self.tool = Tool::Brush,
            1 => self.tool = Tool::Line,
            2 => self.tool = Tool::Rect,
            3 => self.tool = Tool::Fill,
            4 => self.radius = clamp_radius(self.radius + 1),
            5 => self.radius = clamp_radius(self.radius - 1),
            6 => {
                self.canvas.undo();
            }
            7 => {
                self.canvas.redo();
            }
            8 => self.canvas.clear(Rgba::WHITE),
            9 => self.save(),
            10 => return true,
            _ => {}
        }
        false
    }
}

fn color_rgb(rgb: u32) -> Rgba {
    Rgba::new((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn text_width(text: &str, scale: i32) -> i32 {
    let font = r9_font::UiFont::active();
    if let Some(w) = font.measure_width(font.px_for_scale(scale), text) {
        return w;
    }
    text.chars().count() as i32 * 6 * scale
}

fn glyph(ch: char) -> [u8; 7] {
    match ch {
        'a' => [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E],
        'c' => [0x00, 0x00, 0x0E, 0x11, 0x10, 0x11, 0x0E],
        'd' => [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F],
        'e' => [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => [0x06, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x08],
        'g' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'h' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'i' => [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x15],
        'n' => [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'o' => [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => [0x00, 0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10],
        'q' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x01],
        'r' => [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E],
        't' => [0x08, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x06],
        'u' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => [0x00, 0x11, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'z' => [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        _ => [0x00; 7],
    }
}

fn fill_rect(frame: &mut [Rgba], w: i32, h: i32, x0: i32, y0: i32, x1: i32, y1: i32, c: Rgba) {
    let xa = x0.max(0);
    let ya = y0.max(0);
    let xb = x1.min(w);
    let yb = y1.min(h);
    for y in ya..yb {
        for x in xa..xb {
            frame[(y * w + x) as usize] = c;
        }
    }
}

fn draw_text(
    frame: &mut [Rgba],
    w: i32,
    h: i32,
    x: i32,
    y: i32,
    text: &str,
    scale: i32,
    color: Rgba,
) {
    let font = r9_font::UiFont::active();
    if font.has_ttf() {
        let px = font.px_for_scale(scale);
        let _ = font.draw_alpha(x, y, px, text, |px_x, px_y, alpha| {
            if px_x < 0 || px_y < 0 || px_x >= w || px_y >= h {
                return;
            }
            let idx = (px_y * w + px_x) as usize;
            if alpha == 255 {
                frame[idx] = color;
            } else {
                let bg = frame[idx];
                let a = alpha as u32;
                let inv = 255 - a;
                frame[idx] = Rgba::new(
                    ((color.r as u32 * a + bg.r as u32 * inv + 127) / 255) as u8,
                    ((color.g as u32 * a + bg.g as u32 * inv + 127) / 255) as u8,
                    ((color.b as u32 * a + bg.b as u32 * inv + 127) / 255) as u8,
                );
            }
        });
        return;
    }
    let scale = scale.max(1);
    for (index, ch) in text.chars().enumerate() {
        let rows = glyph(ch);
        let cx = x + index as i32 * 6 * scale;
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) != 0 {
                    fill_rect(
                        frame,
                        w,
                        h,
                        cx + col * scale,
                        y + row as i32 * scale,
                        cx + (col + 1) * scale,
                        y + (row as i32 + 1) * scale,
                        color,
                    );
                }
            }
        }
    }
}

fn stroke_frame(
    frame: &mut [Rgba],
    w: i32,
    h: i32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    t: i32,
    color: Rgba,
) {
    let t = t.max(1);
    fill_rect(frame, w, h, x0, y0, x1, y0 + t, color);
    fill_rect(frame, w, h, x0, y1 - t, x1, y1, color);
    fill_rect(frame, w, h, x0, y0 + t, x0 + t, y1 - t, color);
    fill_rect(frame, w, h, x1 - t, y0 + t, x1, y1 - t, color);
}

fn render(display_rect: Rectangle, app: &App, open: Option<&MenuHit>, frame: &mut Vec<Rgba>) {
    let w = display_rect.dx().max(1);
    let h = display_rect.dy().max(1);
    frame.clear();
    frame.resize((w * h) as usize, Rgba::from_rgb(0x202020));
    let view_h = (h - PALETTE_HEIGHT).max(1);

    let z = app.zoom;
    for sy in 0..view_h {
        let cy = (sy - app.pan.1).div_euclid(z);
        if cy < 0 || cy >= app.canvas.height() as i32 {
            continue;
        }
        for sx in 0..w {
            let cx = (sx - app.pan.0).div_euclid(z);
            if cx < 0 || cx >= app.canvas.width() as i32 {
                continue;
            }
            if let Some(p) = app.canvas.pixel(cx, cy) {
                frame[(sy * w + sx) as usize] = p;
            }
        }
    }

    for (i, swatch) in PALETTE.iter().enumerate() {
        let (x0, y0, x1, y1) = palette_swatch_bounds(i, w, h);
        fill_rect(frame, w, h, x0, y0, x1, y1, *swatch);
        if *swatch == app.color {
            let border = if *swatch == Rgba::WHITE { Rgba::BLACK } else { Rgba::WHITE };
            stroke_frame(frame, w, h, x0, y0, x1, y1, 2, border);
        }
    }

    if !app.status.is_empty() {
        let tw = text_width(&app.status, 1);
        fill_rect(frame, w, h, 2, 2, 2 + tw + 4, 13, Rgba::BLACK);
        draw_text(frame, w, h, 4, 4, &app.status, 1, Rgba::WHITE);
    }

    if let Some(hit) = open {
        let origin = (display_rect.min.x, display_rect.min.y);
        for op in hit.paint(&app.menu, |s| text_width(s, 1)) {
            match op {
                MenuPaint::Fill { r, rgb } => {
                    fill_rect(
                        frame,
                        w,
                        h,
                        r.min.x - origin.0,
                        r.min.y - origin.1,
                        r.max.x - origin.0,
                        r.max.y - origin.1,
                        color_rgb(rgb),
                    );
                }
                MenuPaint::Border { r, width, rgb } => {
                    stroke_frame(
                        frame,
                        w,
                        h,
                        r.min.x - origin.0,
                        r.min.y - origin.1,
                        r.max.x - origin.0,
                        r.max.y - origin.1,
                        width,
                        color_rgb(rgb),
                    );
                }
                MenuPaint::Text { at, text, rgb } => {
                    draw_text(
                        frame,
                        w,
                        h,
                        at.x - origin.0,
                        at.y - origin.1,
                        &text,
                        1,
                        color_rgb(rgb),
                    );
                }
            }
        }
    }
}

fn run() -> Result<(), String> {
    let opts = parse_args(std::env::args().skip(1))?;
    let canvas = match &opts.file {
        Some(path) => codec::load(path)?,
        None => Canvas::new(opts.width, opts.height),
    };
    let mut app = App::new(canvas, opts.file.clone());

    let mut display =
        Display::<FsDrawTransport>::connect().map_err(|e| format!("initdraw failed: {e}"))?;

    enum Ev {
        Mouse(MouseEvent),
        Key(char),
    }

    let (tx, rx) = mpsc::channel();
    let mtx = tx.clone();
    let _ = std::thread::Builder::new().name("paint-mouse".into()).spawn(move || {
        if let Ok(mut mouse) = Mousectl::open() {
            while let Ok(ev) = mouse.read() {
                if mtx.send(Ev::Mouse(ev)).is_err() {
                    break;
                }
            }
        }
    });
    let _ = std::thread::Builder::new().name("paint-kbd".into()).spawn(move || {
        if let Ok(mut kbd) = Keyboardctl::open() {
            while let Ok(ch) = kbd.read_rune() {
                if tx.send(Ev::Key(ch)).is_err() {
                    break;
                }
            }
        }
    });

    let mut open: Option<MenuHit> = None;
    let mut frame: Vec<Rgba> = Vec::new();
    let width = |s: &str| text_width(s, 1);
    loop {
        let r = display.screen_rect();
        render(r, &app, open.as_ref(), &mut frame);
        if r.dx() > 0 && r.dy() > 0 {
            let mut wire = Vec::with_capacity(frame.len() * 4);
            for p in &frame {
                wire.extend_from_slice(&[p.r, p.g, p.b, p.a]);
            }
            display.screen.load_rgba(r, &wire).map_err(|e| e.to_string())?;
            display.flush().map_err(|e| e.to_string())?;
        }

        let Ok(ev) = rx.recv() else { return Ok(()) };
        match ev {
            Ev::Key('q' | '\u{4}' | '\u{7f}') => return Ok(()),
            Ev::Key('u') => {
                app.canvas.undo();
            }
            Ev::Key('r') => {
                app.canvas.redo();
            }
            Ev::Key('c') => app.canvas.clear(Rgba::WHITE),
            Ev::Key('s') => app.save(),
            Ev::Key('+' | '=') => {
                let focus = Point::new(r.dx() / 2, (r.dy() - PALETTE_HEIGHT).max(1) / 2);
                app.zoom_by(1, focus);
            }
            Ev::Key('-') => {
                let focus = Point::new(r.dx() / 2, (r.dy() - PALETTE_HEIGHT).max(1) / 2);
                app.zoom_by(-1, focus);
            }
            Ev::Key(_) => {}
            Ev::Mouse(m) if m.resized => {
                let _ = display.reattach_winname();
            }
            Ev::Mouse(m) => {
                let origin = r.min;
                let local = Point::new(m.xy.x - origin.x, m.xy.y - origin.y);
                let w = r.dx();
                let h = r.dy();
                let view_h = (h - PALETTE_HEIGHT).max(1);

                if let Some(mut hit) = open.take() {
                    match hit.track(&mut app.menu, &m) {
                        MenuEvent::Tracking => open = Some(hit),
                        MenuEvent::Chosen(item) => {
                            if app.menu_action(item) {
                                return Ok(());
                            }
                        }
                        MenuEvent::Cancelled => {}
                    }
                    continue;
                }

                if m.has_button(BUTTON_3) {
                    open = Some(MenuHit::start(3, &mut app.menu, width, 7, &m, r));
                    continue;
                }

                let scroll = m.scroll_direction();
                if scroll != 0 {
                    app.zoom_by(scroll, local);
                    continue;
                }

                if m.has_button(BUTTON_2) {
                    if let Some(last) = app.pan_drag {
                        app.pan.0 += local.x - last.x;
                        app.pan.1 += local.y - last.y;
                    }
                    app.pan_drag = Some(local);
                    continue;
                } else {
                    app.pan_drag = None;
                }

                if m.has_button(BUTTON_1) {
                    if let Some(i) = palette_swatch_at(local.x, local.y, w, h) {
                        app.color = PALETTE[i];
                        app.drag = Some(Drag::Noop);
                        continue;
                    }
                    if local.y >= view_h || local.y < 0 {
                        continue;
                    }
                    let (cx, cy) = app.to_canvas(local);
                    if app.drag.is_none() {
                        match app.tool {
                            Tool::Brush | Tool::Eraser => {
                                let c = if app.tool == Tool::Eraser {
                                    Rgba::WHITE
                                } else {
                                    app.color
                                };
                                app.canvas.checkpoint();
                                app.canvas.brush_stroke((cx, cy), (cx, cy), app.radius, c);
                                app.drag = Some(Drag::Brush { last: (cx, cy), color: c });
                            }
                            Tool::Line | Tool::Rect | Tool::Circle => {
                                app.canvas.checkpoint();
                                let base = app.canvas.clone_pixels();
                                app.apply_shape(base.clone(), (cx, cy), (cx, cy), app.tool);
                                app.drag = Some(Drag::Shape {
                                    base,
                                    start: (cx, cy),
                                    tool: app.tool,
                                });
                            }
                            Tool::Fill => {
                                app.canvas.paint_fill(cx, cy, app.color);
                                app.drag = Some(Drag::Noop);
                            }
                            Tool::Eyedropper => {
                                if let Some(c) = app.canvas.eyedrop(cx, cy) {
                                    app.color = c;
                                }
                                app.drag = Some(Drag::Noop);
                            }
                        }
                    } else {
                        match app.drag.take() {
                            Some(Drag::Brush { last, color }) => {
                                app.canvas.brush_stroke(last, (cx, cy), app.radius, color);
                                app.drag = Some(Drag::Brush { last: (cx, cy), color });
                            }
                            Some(Drag::Shape { base, start, tool }) => {
                                app.apply_shape(base.clone(), start, (cx, cy), tool);
                                app.drag = Some(Drag::Shape { base, start, tool });
                            }
                            Some(Drag::Noop) => app.drag = Some(Drag::Noop),
                            None => {}
                        }
                    }
                } else {
                    app.drag = None;
                }
            }
        }
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("paint: {e}");
    }
}
