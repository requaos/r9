#![forbid(unsafe_code)]

//! The `r9-gpui` acme view: Harvey's row, column and window texts drawn
//! with their frames, scroll bars (`scrl.c`), selections and ticks, and
//! Plan 9's three buttons routed to text positions: `1` selects, `2`
//! executes, `3` looks, `1+2` cuts and `1+3` pastes.

use std::cell::Cell;
use std::rc::Rc;

use r9_desktop_config::ColorRole;
use r9_draw::frame::FrameLine;
use r9_draw::input::{MouseEvent, SCROLL_DOWN, SCROLL_UP};
use r9_draw::{Color, Point, Rectangle};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive};
use r9_gpui::theme::Theme;
use r9_gpui::{
    Chord, ChordEvent, MouseButton, Pixels, PlatformEvent, Point as GpuiPoint, PresentedFrame,
    PresenterError, R9Window, ScenePresenter, ScrollDelta, ScrollWheelEvent,
};

use crate::addr::RuneRange;
use crate::font::AcmeFont;
use crate::fs::AcmeFs;
use crate::layout::{BORDER, SCROLL_WID, TextId, WinId};
use crate::look::Action;

/// libframe's `FRTICKW`.
pub const FRTICKW: i32 = 3;

/// acme's scene palette derived from the shared desktop [`Theme`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcmeColors {
    /// `tagcols[BACK]` ← `MenuBg`.
    pub tag_back: Color,
    /// `tagcols[HIGH]` ← `SelectionBg`.
    pub tag_high: Color,
    /// `tagcols[BORD]` ← `IdleBorder`.
    pub tag_bord: Color,
    /// `textcols[BACK]` ← `WindowBg`.
    pub body_back: Color,
    /// `textcols[HIGH]` ← `SelectionBg`.
    pub body_high: Color,
    /// `textcols[BORD]` ← `FocusBorder`.
    pub body_bord: Color,
    /// Text glyphs, caret tick and tag text ← `WindowFg`.
    pub text: Color,
    /// The dirty window's button centre ← `TitleFocused`.
    pub mod_button: Color,
    /// The column button ← `TitleBg`.
    pub col_button: Color,
    /// The lines between rows, columns and windows ← `IdleBorder`.
    pub border: Color,
    /// A column's background below its windows ← `WindowBgUnfocused`.
    pub column_back: Color,
}

impl AcmeColors {
    /// Map the shared theme roles onto acme's Harvey palette.
    pub fn from_theme(theme: &Theme) -> Self {
        Self {
            tag_back: theme.color(ColorRole::MenuBg),
            tag_high: theme.color(ColorRole::SelectionBg),
            tag_bord: theme.color(ColorRole::IdleBorder),
            body_back: theme.color(ColorRole::WindowBg),
            body_high: theme.color(ColorRole::SelectionBg),
            body_bord: theme.color(ColorRole::FocusBorder),
            text: theme.color(ColorRole::WindowFg),
            mod_button: theme.color(ColorRole::TitleFocused),
            col_button: theme.color(ColorRole::TitleBg),
            border: theme.color(ColorRole::IdleBorder),
            column_back: theme.color(ColorRole::WindowBgUnfocused),
        }
    }
}

/// What a chord did to the acme model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcmeChordOutcome {
    /// The pointer was outside every text or the chord had no target.
    None,
    /// Button 2 ran a builtin.
    Executed { text: TextId, command: String },
    /// Button 2 named a command acme does not know: run it externally.
    Run { win: Option<WinId>, command: String },
    /// Button 2 on `Exit`.
    Exit,
    /// Button 3 looked a token up.
    Plumbed { text: TextId, token: String },
    /// The click went to the window's event client.
    Delivered { win: WinId },
    /// Button 2 or 3 in a scroll bar.
    Scrolled { win: WinId, line: usize },
    /// `1+2` removed the selection into the snarf buffer.
    Cut { text: TextId, range: RuneRange, snarf: String },
    /// `1+3` replaced the selection with the snarf buffer.
    Pasted { text: TextId, range: RuneRange, snarf: String },
}

/// What one `/dev/mouse` record did to the acme model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcmeInputOutcome {
    Chord(AcmeChordOutcome),
    Scrolled {
        win: WinId,
        line: usize,
    },
    /// Button 1 set a text's selection.
    Selected {
        text: TextId,
        range: RuneRange,
    },
}

/// The acme scene builder and mouse router.
#[derive(Clone, Debug)]
pub struct AcmeGpuiView {
    screen: Rectangle,
    font: Rc<AcmeFont>,
    theme: Theme,
    drag: Cell<Option<(TextId, usize)>>,
}

fn pt(p: GpuiPoint<Pixels>) -> Point {
    Point::new(p.x.0.round() as i32, p.y.0.round() as i32)
}

fn fill(scene: &mut Scene, rect: Rectangle, clip: Rectangle, color: Color) {
    if let Some(r) = rect.intersect(clip)
        && !r.is_empty()
    {
        scene.push(ScenePrimitive::Quad(Quad::new(r, color)));
    }
}

/// Harvey `scrl.c:scrpos`: the thumb for runes `p0..p1` of `tot` in `r`.
pub fn scrpos(r: Rectangle, p0: usize, p1: usize, tot: usize) -> Rectangle {
    let mut q = r;
    let h = r.dy() as u64;
    if tot == 0 {
        return q;
    }
    let (mut p0, mut p1, mut tot) = (p0 as u64, p1 as u64, tot as u64);
    if tot > 1024 * 1024 {
        tot >>= 10;
        p0 >>= 10;
        p1 >>= 10;
    }
    if p0 > 0 {
        q.min.y += (h * p0 / tot) as i32;
    }
    if p1 < tot {
        q.max.y -= (h * (tot - p1) / tot) as i32;
    }
    if q.max.y < q.min.y + 2 {
        if q.min.y + 2 <= r.max.y {
            q.max.y = q.min.y + 2;
        } else {
            q.min.y = q.max.y - 2;
        }
    }
    q
}

// The x of rune `q` on a laid-out line.
fn x_of(line: &FrameLine, q: usize, left: i32, cell_w: i32) -> i32 {
    for span in &line.spans {
        if q < span.end {
            return left + span.x + (q.saturating_sub(span.start) as i32) * cell_w;
        }
    }
    left + line.content_width()
}

impl AcmeGpuiView {
    /// A view over `screen` with the builtin face and the classic theme.
    pub fn new(screen: Rectangle) -> Self {
        Self::with_theme_font(screen, Rc::new(AcmeFont::builtin()), Theme::classic())
    }

    /// A view over `screen` drawing with `font` and the classic theme.
    pub fn with_font(screen: Rectangle, font: Rc<AcmeFont>) -> Self {
        Self::with_theme_font(screen, font, Theme::classic())
    }

    /// A view over `screen` with the builtin face and `theme`.
    pub fn with_theme(screen: Rectangle, theme: Theme) -> Self {
        Self::with_theme_font(screen, Rc::new(AcmeFont::builtin()), theme)
    }

    /// A view over `screen` drawing with `font` and `theme`.
    pub fn with_theme_font(screen: Rectangle, font: Rc<AcmeFont>, theme: Theme) -> Self {
        Self { screen: screen.canonical(), font, theme, drag: Cell::new(None) }
    }

    /// The current screen rectangle.
    pub fn screen(&self) -> Rectangle {
        self.screen
    }

    pub fn font(&self) -> &AcmeFont {
        &self.font
    }

    pub fn font_rc(&self) -> Rc<AcmeFont> {
        self.font.clone()
    }

    /// The active shared theme.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Replace the active shared theme.
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// Replace the drawing face.
    pub fn set_font(&mut self, font: Rc<AcmeFont>) {
        self.font = font;
    }

    /// The scene palette for the active theme.
    pub fn colors(&self) -> AcmeColors {
        AcmeColors::from_theme(&self.theme)
    }

    /// Build the scene from the acme layout and documents.
    pub fn build_scene(&self, fs: &AcmeFs) -> Scene {
        let mut scene = Scene::new(self.screen);
        let screen = self.screen;
        let layout = &fs.layout;
        let colors = self.colors();
        let (_, line_h) = layout.metrics();
        fill(&mut scene, screen, screen, colors.border);
        fill(&mut scene, layout.row_tag_rect(), screen, colors.tag_back);
        self.push_text(&mut scene, fs, TextId::RowTag, colors.tag_high, &colors);
        for column in layout.columns() {
            fill(&mut scene, column.rect, screen, colors.column_back);
            fill(&mut scene, column.tag_rect, screen, colors.tag_back);
            let button = Rectangle::from_coords(
                column.tag_rect.min.x,
                column.tag_rect.min.y,
                column.tag_rect.min.x + SCROLL_WID,
                column.tag_rect.max.y,
            );
            fill(&mut scene, button, column.tag_rect, colors.col_button);
            self.push_text(&mut scene, fs, TextId::ColTag(column.id), colors.tag_high, &colors);
            for pane in &column.panes {
                let Some(doc) = fs.docs.get(&pane.id) else { continue };
                let border = Rectangle::from_coords(
                    pane.rect.min.x,
                    pane.rect.min.y - BORDER,
                    pane.rect.max.x,
                    pane.rect.min.y,
                );
                fill(&mut scene, border, column.rect, colors.border);
                fill(&mut scene, pane.tag_rect, screen, colors.tag_back);
                let rule = Rectangle::from_coords(
                    pane.rect.min.x,
                    pane.tag_rect.max.y,
                    pane.rect.max.x,
                    pane.body_all.min.y,
                );
                fill(&mut scene, rule, pane.rect, colors.tag_bord);
                self.push_text(&mut scene, fs, TextId::Tag(pane.id), colors.tag_high, &colors);
                self.push_button(&mut scene, pane.tag_rect.min, pane.rect, line_h, doc, &colors);
                fill(&mut scene, pane.body_all, screen, colors.body_back);
                self.push_scrollbar(&mut scene, fs, pane.id, &colors);
                self.push_text(&mut scene, fs, TextId::Body(pane.id), colors.body_high, &colors);
            }
        }
        scene
    }

    fn push_button(
        &self,
        scene: &mut Scene,
        at: Point,
        clip: Rectangle,
        line_h: i32,
        doc: &crate::fs::Document,
        colors: &AcmeColors,
    ) {
        let all = Rectangle::new(at, at.add(Point::new(SCROLL_WID + 2, line_h + 1)));
        let Some(all) = all.intersect(clip) else { return };
        scene.push(ScenePrimitive::Quad(Quad::new(all, colors.tag_back)));
        let framed = Rectangle::from_coords(all.min.x, all.min.y, all.max.x - 2, all.max.y);
        scene.push(ScenePrimitive::Quad(
            Quad::new(framed, colors.tag_back).with_border(colors.tag_bord, [2.0; 4]),
        ));
        let scratch = doc.path.ends_with('/') || doc.path.ends_with("+Errors");
        if doc.dirty && !scratch {
            fill(scene, framed.inset(2), framed, colors.mod_button);
        }
    }

    // Harvey `textscrdraw`: the bar in BORD, the visible part in BACK with a
    // BORD line at its right.
    fn push_scrollbar(&self, scene: &mut Scene, fs: &AcmeFs, id: WinId, colors: &AcmeColors) {
        let Some(pane) = fs.layout.pane(id) else { return };
        let bar = pane.scroll_rect;
        if bar.is_empty() {
            return;
        }
        let (org, end) = self.visible_range(fs, id);
        let total = fs.docs.get(&id).map_or(0, |doc| doc.body.len_chars());
        fill(scene, bar, bar, colors.body_bord);
        let thumb = scrpos(bar, org, end, total);
        fill(scene, thumb, bar, colors.body_back);
        let edge = Rectangle::from_coords(thumb.max.x - 1, thumb.min.y, thumb.max.x, thumb.max.y);
        fill(scene, edge, bar, colors.body_bord);
    }

    /// The runes a body shows: its origin and one past its last visible rune.
    pub fn visible_range(&self, fs: &AcmeFs, id: WinId) -> (usize, usize) {
        let Some(pane) = fs.layout.pane(id) else { return (0, 0) };
        let lines = pane.frame.lines();
        let rows = fs.layout.visible_lines(id);
        let first = pane.scroll_line.min(lines.len().saturating_sub(1));
        let org = lines.get(first).map_or(0, |line| line.start);
        let last = (first + rows).min(lines.len());
        let end = if last > first { lines[last - 1].end } else { org };
        (org, end.max(org))
    }

    fn push_text(
        &self,
        scene: &mut Scene,
        fs: &AcmeFs,
        t: TextId,
        high: Color,
        colors: &AcmeColors,
    ) {
        let layout = &fs.layout;
        let (Some(rect), Some(frame)) = (layout.text_rect(t), layout.frame(t)) else { return };
        if rect.is_empty() {
            return;
        }
        let (cell_w, line_h) = layout.metrics();
        let first = layout.origin_line(t);
        let rows = layout.rows_of(t);
        let lines = frame.lines();
        let sel = fs.sel_of(t);
        for (row, line) in lines.iter().skip(first).take(rows).enumerate() {
            let y = rect.min.y + row as i32 * line_h;
            let (a, b) = (sel.q0.max(line.start), sel.q1.min(line.end));
            if a < b {
                let x0 = x_of(line, a, rect.min.x, cell_w);
                let x1 = if b > line.content_end {
                    rect.max.x
                } else {
                    x_of(line, b, rect.min.x, cell_w)
                };
                fill(scene, Rectangle::from_coords(x0, y, x1, y + line_h), rect, high);
            }
            self.push_line(scene, line, rect, y, colors.text);
        }
        if sel.is_empty()
            && let Some(p) = layout.pt_of_char(t, sel.q0)
        {
            let x = p.x - 1;
            let tick = Rectangle::from_coords(x, p.y, (x + FRTICKW).min(rect.max.x), p.y + line_h);
            let clip = Rectangle::from_coords(rect.min.x - 1, rect.min.y, rect.max.x, rect.max.y);
            let Some(tick) = tick.intersect(clip) else { return };
            let mid = FRTICKW / 2;
            fill(
                scene,
                Rectangle::from_coords(x + mid, p.y, x + mid + 1, p.y + line_h),
                tick,
                colors.text,
            );
            fill(
                scene,
                Rectangle::from_coords(x, p.y, x + FRTICKW, p.y + FRTICKW),
                tick,
                colors.text,
            );
            let bottom = p.y + line_h;
            fill(
                scene,
                Rectangle::from_coords(x, bottom - FRTICKW, x + FRTICKW, bottom),
                tick,
                colors.text,
            );
        }
    }

    // One line's glyphs as merged horizontal runs per pixel row.
    fn push_line(&self, scene: &mut Scene, line: &FrameLine, rect: Rectangle, y: i32, text: Color) {
        let height = self.font.height().max(1) as usize;
        let cell_w = self.font.width();
        let mut rows: Vec<Vec<(i32, i32)>> = vec![Vec::new(); height];
        let chars: Vec<char> = line.text.chars().collect();
        let mut k = 0;
        for span in &line.spans {
            for j in 0..span.end.saturating_sub(span.start) {
                let Some(&ch) = chars.get(k) else { break };
                k += 1;
                if ch == '\t' {
                    continue;
                }
                let x = rect.min.x + span.x + j as i32 * cell_w;
                for run in self.font.runs(ch).iter() {
                    let Some(row) = rows.get_mut(run.y as usize) else { continue };
                    let (x0, x1) = (x + run.x0, x + run.x1);
                    match row.last_mut() {
                        Some(last) if last.1 >= x0 => last.1 = last.1.max(x1),
                        _ => row.push((x0, x1)),
                    }
                }
            }
        }
        for (dy, runs) in rows.into_iter().enumerate() {
            let yy = y + dy as i32;
            for (x0, x1) in runs {
                fill(scene, Rectangle::from_coords(x0, yy, x1, yy + 1), rect, text);
            }
        }
    }

    fn scrollbar_hit(&self, fs: &AcmeFs, point: Point) -> Option<WinId> {
        let id = fs.layout.pane_at(point)?;
        fs.layout.pane(id)?.scroll_rect.contains(point).then_some(id)
    }

    // Harvey `textscroll`: 1 back, 2 absolute, 3 forward.
    fn scroll_click(&self, fs: &mut AcmeFs, id: WinId, button: u8, point: Point) -> usize {
        let (_, line_h) = fs.layout.metrics();
        let Some(pane) = fs.layout.pane(id) else { return 0 };
        let bar = pane.scroll_rect;
        let current = pane.scroll_line;
        let total = pane.frame.line_count();
        let lines = (((point.y - bar.min.y) / line_h).max(1)) as usize;
        let target = match button {
            1 => current.saturating_sub(lines),
            2 => total * (point.y - bar.min.y).max(0) as usize / bar.dy().max(1) as usize,
            _ => current + lines,
        };
        fs.layout.scroll_to(id, target);
        fs.layout.pane(id).map_or(0, |pane| pane.scroll_line)
    }

    // Tag scroll strips hold the button, not text.
    fn text_hit(&self, fs: &AcmeFs, point: Point) -> Option<(TextId, usize)> {
        let t = fs.layout.text_at(point)?;
        let rect = fs.layout.text_rect(t)?;
        if point.x < rect.min.x {
            return None;
        }
        Some((t, fs.layout.char_of_pt(t, point)?))
    }

    /// Route a 3-button chord into the acme model at its pointer position.
    pub fn route_chord(&self, fs: &mut AcmeFs, event: &ChordEvent) -> AcmeChordOutcome {
        let point = pt(event.position);
        if let Some(win) = self.scrollbar_hit(fs, point) {
            let button = match event.chord {
                Chord::Exec => 2,
                Chord::Plumb => 3,
                _ => return AcmeChordOutcome::None,
            };
            let line = self.scroll_click(fs, win, button, point);
            return AcmeChordOutcome::Scrolled { win, line };
        }
        let Some((t, q)) = self.text_hit(fs, point) else { return AcmeChordOutcome::None };
        if let Some(id) = t.window() {
            fs.layout.focus(id);
        }
        match event.chord {
            Chord::Exec => match fs.execute(t, q, q, false) {
                Action::Delivered { win } => AcmeChordOutcome::Delivered { win },
                Action::Builtin { command } => AcmeChordOutcome::Executed { text: t, command },
                Action::Run { win, command } => AcmeChordOutcome::Run { win, command },
                Action::Exit => AcmeChordOutcome::Exit,
                Action::None | Action::Looked { .. } => AcmeChordOutcome::None,
            },
            Chord::Plumb => match fs.look3(t, q, q, false) {
                Action::Delivered { win } => AcmeChordOutcome::Delivered { win },
                Action::Looked { token } => AcmeChordOutcome::Plumbed { text: t, token },
                _ => AcmeChordOutcome::None,
            },
            Chord::Snarf => {
                let t = self.drag.get().map_or(t, |(anchor, _)| anchor);
                let range = fs.sel_of(t);
                if range.is_empty() {
                    return AcmeChordOutcome::None;
                }
                let snarf: String = fs.runes_of(t)[range.q0..range.q1].iter().collect();
                fs.snarf = snarf.clone().into_bytes();
                fs.replace_text(t, range, "", 'M');
                fs.set_sel(t, RuneRange::caret(range.q0));
                AcmeChordOutcome::Cut { text: t, range, snarf }
            }
            Chord::Paste => {
                let t = self.drag.get().map_or(t, |(anchor, _)| anchor);
                let snarf = String::from_utf8_lossy(&fs.snarf).into_owned();
                if snarf.is_empty() {
                    return AcmeChordOutcome::None;
                }
                let range = fs.replace_text(t, fs.sel_of(t), &snarf, 'M');
                fs.set_sel(t, range);
                AcmeChordOutcome::Pasted { text: t, range, snarf }
            }
        }
    }

    /// Feed one record through `window` and route its buttons and wheel steps.
    pub fn handle_mouse(
        &self,
        fs: &mut AcmeFs,
        window: &R9Window,
        packet: MouseEvent,
    ) -> Vec<AcmeInputOutcome> {
        if packet.buttons & (SCROLL_UP | SCROLL_DOWN) != 0 {
            // `page` steps by the hovered pane's rows, not the whole window's.
            let point = pt(window.local_position(packet.xy));
            if let Some(win) = fs.layout.pane_at(point) {
                window.set_viewport_rows(fs.layout.visible_lines(win) as u64);
            }
        }
        let mut out = Vec::new();
        for event in window.handle_mouse(packet) {
            match event {
                PlatformEvent::Chord(chord) => {
                    out.push(AcmeInputOutcome::Chord(self.route_chord(fs, &chord)));
                }
                PlatformEvent::ScrollWheel(wheel) => {
                    if let Some((win, line)) = self.route_scroll(fs, &wheel) {
                        out.push(AcmeInputOutcome::Scrolled { win, line });
                    }
                }
                PlatformEvent::MouseDown(down) if down.button == MouseButton::Left => {
                    out.extend(self.press(fs, down.position, down.click_count));
                }
                PlatformEvent::MouseMove(moved)
                    if moved.pressed_button == Some(MouseButton::Left) =>
                {
                    out.extend(self.sweep(fs, moved.position));
                }
                PlatformEvent::MouseUp(up) if up.button == MouseButton::Left => self.drag.set(None),
                _ => {}
            }
        }
        out
    }

    /// Button 1 down: scroll back in a scroll bar, else select in a text.
    pub fn press(
        &self,
        fs: &mut AcmeFs,
        position: GpuiPoint<Pixels>,
        clicks: usize,
    ) -> Option<AcmeInputOutcome> {
        let point = pt(position);
        if let Some(win) = self.scrollbar_hit(fs, point) {
            let line = self.scroll_click(fs, win, 1, point);
            return Some(AcmeInputOutcome::Scrolled { win, line });
        }
        let (t, q) = self.text_hit(fs, point)?;
        if let Some(id) = t.window() {
            fs.layout.focus(id);
        }
        fs.layout.typing = Some(t);
        let range = if clicks >= 2 { fs.double_click(t, q) } else { RuneRange::caret(q) };
        fs.set_sel(t, range);
        self.drag.set((clicks < 2).then_some((t, q)));
        Some(AcmeInputOutcome::Selected { text: t, range: fs.sel_of(t) })
    }

    /// Button 1 held and moved: extend the selection from where it went down.
    pub fn sweep(&self, fs: &mut AcmeFs, position: GpuiPoint<Pixels>) -> Option<AcmeInputOutcome> {
        let (t, anchor) = self.drag.get()?;
        let q = fs.layout.char_of_pt(t, pt(position))?;
        fs.set_sel(t, RuneRange::new(anchor, q));
        Some(AcmeInputOutcome::Selected { text: t, range: fs.sel_of(t) })
    }

    /// Focus the text under `position` and put its caret there.
    pub fn select_at(
        &self,
        fs: &mut AcmeFs,
        position: GpuiPoint<Pixels>,
    ) -> Option<(TextId, usize)> {
        let outcome = self.press(fs, position, 1);
        self.drag.set(None);
        match outcome? {
            AcmeInputOutcome::Selected { text, range } => Some((text, range.q0)),
            _ => None,
        }
    }

    /// Type one rune into the text last clicked, else the focused body.
    pub fn type_rune(&self, fs: &mut AcmeFs, rune: char) -> Option<TextId> {
        let t = fs
            .layout
            .typing
            .filter(|t| fs.text_of(*t).is_some())
            .or_else(|| fs.layout.focused().map(TextId::Body))?;
        fs.type_rune(t, rune).then_some(t)
    }

    /// Apply one already-scaled wheel step to the hovered pane without
    /// focusing it; returns the pane and its new first line.
    pub fn route_scroll(
        &self,
        fs: &mut AcmeFs,
        event: &ScrollWheelEvent,
    ) -> Option<(WinId, usize)> {
        let point = pt(event.position);
        let win = fs.layout.pane_at(point)?;
        let (_, line_h) = fs.layout.metrics();
        let lines = match event.delta {
            ScrollDelta::Lines { y, .. } => y,
            ScrollDelta::Pixels { y, .. } => y / line_h as f32,
        };
        let step = lines.abs().round() as usize;
        let current = fs.layout.pane(win)?.scroll_line;
        let target =
            if lines > 0.0 { current.saturating_sub(step) } else { current.saturating_add(step) };
        fs.layout.scroll_to(win, target);
        Some((win, fs.layout.pane(win)?.scroll_line))
    }

    /// Present the scene through a testable seam.
    pub fn present(
        &self,
        fs: &AcmeFs,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<PresentedFrame, PresenterError> {
        presenter.resize(self.screen.dx().max(1) as u32, self.screen.dy().max(1) as u32)?;
        presenter.render(&self.build_scene(fs))
    }
}
