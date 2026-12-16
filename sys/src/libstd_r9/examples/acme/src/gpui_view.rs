#![forbid(unsafe_code)]

//! The `r9-gpui` acme view: columns, tags, scrollbars and selections.
//!
//! Plan 9's three-button vocabulary is routed back into the normal acme
//! document/event model: `2` executes, `3` plumbs/looks, `1+2` cuts and
//! `1+3` pastes.

use r9_draw::input::{MouseEvent, SCROLL_DOWN, SCROLL_UP};
use r9_draw::{Color, Point, Rectangle};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive};
use r9_gpui::{
    Chord, ChordEvent, MouseButton, Pixels, PlatformEvent, Point as GpuiPoint, PresentedFrame,
    PresenterError, R9Window, ScenePresenter, ScrollDelta, ScrollWheelEvent,
};

use crate::addr::RuneRange;
use crate::fs::{AcmeFs, Document};
use crate::layout::{AcmeLayout, LINE_HEIGHT, PaneLayout, WinId};

/// The focused tag accent.
pub const TAG_ACTIVE: Color = Color(0x0F76_6EFF);
/// The idle tag background.
pub const TAG_BG: Color = Color(0xE2E8_F0FF);
/// The body background.
pub const BODY_BG: Color = Color(0xFFFF_FFFF);
/// The desktop background behind the columns.
pub const DESKTOP_BG: Color = Color(0x1F29_38FF);
/// The selection highlight.
pub const SELECTION: Color = Color(0xC5D8_F7FF);
/// The scrollbar track.
pub const SCROLL_TRACK: Color = Color(0xE2E8_F0FF);
/// The scrollbar thumb.
pub const SCROLL_THUMB: Color = Color(0x6474_8BFF);
/// The dirty-window marker.
pub const DIRTY_MARK: Color = Color(0x2563_EBFF);
/// Body text placeholder.
pub const TEXT_MARK: Color = Color(0x3341_55FF);

/// What a chord did to the acme model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcmeChordOutcome {
    /// The pointer was outside every window or the chord had no target.
    None,
    /// Button 2 ran a built-in tag command or selection.
    Executed { win: WinId, command: String },
    /// Button 2 named a command acme does not know: run it externally.
    Run { win: WinId, command: String },
    /// Button 3 routed a token through `Look`/the plumber.
    Plumbed { win: WinId, token: String },
    /// `1+2` removed the selection and wrote `/dev/snarf`.
    Cut { win: WinId, range: RuneRange, text: String },
    /// `1+3` replaced the selection with `/dev/snarf`.
    Pasted { win: WinId, range: RuneRange, text: String },
}

/// What one `/dev/mouse` record did to the acme model.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcmeInputOutcome {
    Chord(AcmeChordOutcome),
    Scrolled {
        win: WinId,
        line: usize,
    },
    /// Button 1 focused a window and set its caret.
    Selected {
        win: WinId,
        caret: usize,
    },
}

/// The acme scene builder and chord router.
#[derive(Clone, Debug)]
pub struct AcmeGpuiView {
    screen: Rectangle,
}

impl AcmeGpuiView {
    /// Build a view over `screen`.
    pub fn new(screen: Rectangle) -> Self {
        Self { screen: screen.canonical() }
    }

    /// The current screen rectangle.
    pub fn screen(&self) -> Rectangle {
        self.screen
    }

    /// Build the scene from the acme layout and documents.
    pub fn build_scene(&self, fs: &AcmeFs) -> Scene {
        let mut scene = Scene::new(self.screen);
        scene.push(ScenePrimitive::Quad(Quad::new(self.screen, DESKTOP_BG)));
        let focused = fs.layout.focused();
        for column in fs.layout.columns() {
            for pane in &column.panes {
                let Some(doc) = fs.docs.get(&pane.id) else { continue };
                let active = focused == Some(pane.id);
                scene.push(ScenePrimitive::Quad(
                    Quad::new(pane.tag_rect, if active { Color(0xD1FA_F1FF) } else { TAG_BG })
                        .with_border(
                            if active { TAG_ACTIVE } else { Color::DIVIDER_GREY },
                            [1.0; 4],
                        ),
                ));
                scene.push(ScenePrimitive::Quad(Quad::new(pane.body_rect, BODY_BG)));
                let tag_mark = Rectangle::from_coords(
                    pane.tag_rect.min.x + 6,
                    pane.tag_rect.min.y + 8,
                    pane.tag_rect.min.x
                        + 6
                        + (pane.tag.chars().count() * 6)
                            .min((pane.tag_rect.dx() - 12).max(0) as usize)
                            .max(20) as i32,
                    pane.tag_rect.min.y + 12,
                );
                scene.push(ScenePrimitive::Quad(Quad::new(
                    tag_mark,
                    if active { TAG_ACTIVE } else { TEXT_MARK },
                )));
                if doc.dirty {
                    let marker = Rectangle::from_coords(
                        pane.tag_rect.max.x - 12,
                        pane.tag_rect.min.y + 6,
                        pane.tag_rect.max.x - 4,
                        pane.tag_rect.min.y + 14,
                    );
                    scene.push(ScenePrimitive::Quad(Quad::new(marker, DIRTY_MARK)));
                }
                self.push_body(&mut scene, pane, doc);
                self.push_scrollbar(&mut scene, pane);
            }
        }
        scene
    }

    fn push_body(&self, scene: &mut Scene, pane: &PaneLayout, doc: &Document) {
        let lines = pane.frame.lines();
        let total = lines.len().max(1);
        let start = pane.scroll_line.min(total.saturating_sub(1));
        for line in lines.iter().skip(start) {
            let clipped = intersection(line.rect, pane.body_rect);
            if clipped.is_empty() {
                if line.rect.min.y >= pane.body_rect.max.y {
                    break;
                }
                continue;
            }
            let width = line.content_width().max(8);
            let text_rect = Rectangle::from_coords(
                clipped.min.x,
                clipped.min.y + LINE_HEIGHT / 2 - 1,
                (clipped.min.x + width).min(clipped.max.x),
                clipped.min.y + LINE_HEIGHT / 2 + 2,
            );
            scene.push(ScenePrimitive::Quad(Quad::new(text_rect, TEXT_MARK)));
        }

        if doc.sel.q0 < doc.sel.q1 {
            let first = doc.body.char_to_line(doc.sel.q0);
            let last = doc.body.char_to_line(doc.sel.q1.saturating_sub(1));
            for (line_index, line) in lines.iter().enumerate().skip(start) {
                if line_index < first || line_index > last {
                    continue;
                }
                let highlight = intersection(
                    Rectangle::from_coords(
                        line.rect.min.x,
                        line.rect.min.y,
                        line.rect.max.x,
                        line.rect.max.y,
                    ),
                    pane.body_rect,
                );
                if !highlight.is_empty() {
                    scene.push(ScenePrimitive::Quad(Quad::new(highlight, SELECTION)));
                }
            }
        }
    }

    fn push_scrollbar(&self, scene: &mut Scene, pane: &PaneLayout) {
        let track = Rectangle::from_coords(
            pane.body_rect.max.x - 7,
            pane.body_rect.min.y,
            pane.body_rect.max.x - 2,
            pane.body_rect.max.y,
        );
        if track.is_empty() {
            return;
        }
        scene.push(ScenePrimitive::Quad(Quad::new(track, SCROLL_TRACK)));
        let total = pane.frame.line_count().max(1);
        let visible = (track.dy() / LINE_HEIGHT).max(1) as usize;
        let thumb_h = ((track.dy() as usize * visible.min(total)) / total).max(12) as i32;
        let range = (track.dy() - thumb_h).max(0) as f32;
        let offset = if total <= visible {
            0
        } else {
            (pane.scroll_line as f32 / (total - visible) as f32 * range).round() as i32
        };
        scene.push(ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(
                track.min.x,
                track.min.y + offset,
                track.max.x,
                track.min.y + offset + thumb_h,
            ),
            SCROLL_THUMB,
        )));
    }

    /// Route a 3-button chord into the acme model at its pointer position.
    pub fn route_chord(&self, fs: &mut AcmeFs, event: &ChordEvent) -> AcmeChordOutcome {
        let point =
            Point::new(event.position.x.0.round() as i32, event.position.y.0.round() as i32);
        let Some(win) = fs.layout.pane_at(point) else {
            return AcmeChordOutcome::None;
        };
        fs.layout.focus(win);
        match event.chord {
            Chord::Exec => {
                let Some(command) = self.target_text(fs, win, point) else {
                    return AcmeChordOutcome::None;
                };
                let builtin = fs.apply_tag_command(win, &command);
                fs.emit_event(win, 'M', 'x', 0, 0, 0, &command);
                if builtin {
                    AcmeChordOutcome::Executed { win, command }
                } else {
                    AcmeChordOutcome::Run { win, command }
                }
            }
            Chord::Plumb => {
                let Some(token) = self.target_text(fs, win, point) else {
                    return AcmeChordOutcome::None;
                };
                fs.look(win, &token);
                fs.emit_event(win, 'M', 'l', 0, 0, 0, &token);
                AcmeChordOutcome::Plumbed { win, token }
            }
            Chord::Snarf => {
                let Some(doc) = fs.docs.get_mut(&win) else {
                    return AcmeChordOutcome::None;
                };
                let range = if doc.sel.q0 < doc.sel.q1 {
                    doc.sel
                } else {
                    let Some(word) = word_range(doc, point_in_body(fs.layout.pane(win), point))
                    else {
                        return AcmeChordOutcome::None;
                    };
                    word
                };
                let text = doc.body.slice_chars(range);
                if text.is_empty() {
                    return AcmeChordOutcome::None;
                }
                fs.snarf = text.clone().into_bytes();
                doc.body.remove_chars(range);
                doc.sel = RuneRange::caret(range.q0);
                doc.dirty = true;
                let body = doc.body.as_string();
                fs.layout.set_pane_text(win, &body);
                fs.emit_event(win, 'M', 'x', range.q0, range.q1, 0, "Snarf");
                AcmeChordOutcome::Cut { win, range, text }
            }
            Chord::Paste => {
                let text = String::from_utf8_lossy(&fs.snarf).into_owned();
                if text.is_empty() {
                    return AcmeChordOutcome::None;
                }
                let Some(doc) = fs.docs.get_mut(&win) else {
                    return AcmeChordOutcome::None;
                };
                let range = doc.sel;
                let q0 = range.q0.min(doc.body.len_chars());
                doc.body.replace_chars(range, &text);
                let added = text.chars().count();
                let new_sel = RuneRange::new(q0, q0 + added);
                doc.sel = new_sel;
                doc.dirty = true;
                let body = doc.body.as_string();
                fs.layout.set_pane_text(win, &body);
                fs.emit_event(win, 'M', 'i', q0, q0, 0, &text.replace('\n', " "));
                AcmeChordOutcome::Pasted { win, range: new_sel, text }
            }
        }
    }

    /// Feed one record through `window` and route its chords and wheel steps.
    pub fn handle_mouse(
        &self,
        fs: &mut AcmeFs,
        window: &R9Window,
        packet: MouseEvent,
    ) -> Vec<AcmeInputOutcome> {
        if packet.buttons & (SCROLL_UP | SCROLL_DOWN) != 0 {
            // `page` steps by the hovered pane's rows, not the whole window's.
            let at = window.local_position(packet.xy);
            let point = Point::new(at.x.0.round() as i32, at.y.0.round() as i32);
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
                    if let Some((win, caret)) = self.select_at(fs, down.position) {
                        out.push(AcmeInputOutcome::Selected { win, caret });
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Focus the window under `position` and put its caret there.
    pub fn select_at(
        &self,
        fs: &mut AcmeFs,
        position: GpuiPoint<Pixels>,
    ) -> Option<(WinId, usize)> {
        let point = Point::new(position.x.0.round() as i32, position.y.0.round() as i32);
        let win = fs.layout.pane_at(point)?;
        fs.layout.focus(win);
        let pane = fs.layout.pane(win)?;
        let doc = fs.docs.get_mut(&win)?;
        let caret = if pane.body_rect.contains(point) {
            pane.frame.charofpt(point).min(doc.body.len_chars())
        } else {
            doc.sel.q1
        };
        doc.sel = RuneRange::caret(caret);
        Some((win, caret))
    }

    /// Type one rune into the focused window's body at its selection.
    pub fn type_rune(&self, fs: &mut AcmeFs, rune: char) -> Option<WinId> {
        let win = fs.layout.focused()?;
        let doc = fs.docs.get_mut(&win)?;
        let sel = doc.sel.clamp(doc.body.len_chars());
        let (q0, text) = match rune {
            '\x08' if sel.q0 == sel.q1 && sel.q0 > 0 => {
                doc.body.remove_chars(RuneRange::new(sel.q0 - 1, sel.q0));
                (sel.q0 - 1, None)
            }
            '\x08' => {
                doc.body.remove_chars(sel);
                (sel.q0, None)
            }
            ch if ch == '\n' || ch == '\t' || !ch.is_control() => {
                doc.body.replace_chars(sel, ch.encode_utf8(&mut [0; 4]));
                (sel.q0 + 1, Some(ch))
            }
            _ => return None,
        };
        doc.sel = RuneRange::caret(q0);
        doc.dirty = true;
        let body = doc.body.as_string();
        fs.layout.set_pane_text(win, &body);
        match text {
            Some(ch) => fs.emit_event(win, 'K', 'I', q0 - 1, q0, 0, &ch.to_string()),
            None => fs.emit_event(win, 'K', 'D', q0, sel.q1.max(q0 + 1), 0, ""),
        }
        Some(win)
    }

    /// Apply one already-scaled wheel step to the hovered pane without
    /// focusing it; returns the pane and its new first line.
    pub fn route_scroll(
        &self,
        fs: &mut AcmeFs,
        event: &ScrollWheelEvent,
    ) -> Option<(WinId, usize)> {
        let point =
            Point::new(event.position.x.0.round() as i32, event.position.y.0.round() as i32);
        let win = fs.layout.pane_at(point)?;
        let lines = match event.delta {
            ScrollDelta::Lines { y, .. } => y,
            ScrollDelta::Pixels { y, .. } => y / LINE_HEIGHT as f32,
        };
        let step = lines.abs().round() as usize;
        let current = fs.layout.pane(win)?.scroll_line;
        let target =
            if lines > 0.0 { current.saturating_sub(step) } else { current.saturating_add(step) };
        fs.layout.scroll_to(win, target);
        Some((win, fs.layout.pane(win)?.scroll_line))
    }

    fn target_text(&self, fs: &AcmeFs, win: WinId, point: Point) -> Option<String> {
        let doc = fs.docs.get(&win)?;
        if doc.sel.q0 < doc.sel.q1 {
            let text = doc.body.slice_chars(doc.sel);
            if !text.trim().is_empty() {
                return Some(text.trim().to_owned());
            }
        }
        let pane = fs.layout.pane(win)?;
        if pane.tag_rect.contains(point) {
            let char_at = ((point.x - pane.tag_rect.min.x) / 8).max(0) as usize;
            return word_at(&pane.tag, char_at);
        }
        word_range(doc, Some(pane.frame.charofpt(point))).map(|range| doc.body.slice_chars(range))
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

fn point_in_body(pane: Option<&PaneLayout>, point: Point) -> Option<usize> {
    pane.map(|pane| pane.frame.charofpt(point))
}

fn word_range(doc: &Document, at: Option<usize>) -> Option<RuneRange> {
    let at = at?;
    let chars: Vec<char> = doc.body.as_str().chars().collect();
    if chars.is_empty() {
        return None;
    }
    let at = at.min(chars.len().saturating_sub(1));
    if !is_word(chars[at]) {
        return None;
    }
    let mut start = at;
    while start > 0 && is_word(chars[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < chars.len() && is_word(chars[end]) {
        end += 1;
    }
    Some(RuneRange::new(start, end))
}

fn word_at(text: &str, at: usize) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let at = at.min(chars.len().saturating_sub(1));
    if !is_word(chars[at]) {
        return None;
    }
    let mut start = at;
    while start > 0 && is_word(chars[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < chars.len() && is_word(chars[end]) {
        end += 1;
    }
    Some(chars[start..end].iter().collect())
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | ':' | '#' | '@')
}

fn intersection(a: Rectangle, b: Rectangle) -> Rectangle {
    Rectangle::from_coords(
        a.min.x.max(b.min.x),
        a.min.y.max(b.min.y),
        a.max.x.min(b.max.x),
        a.max.y.min(b.max.y),
    )
}

/// The acme layout rectangle for a column (used by tests and hit helpers).
pub fn column_rect(layout: &AcmeLayout, index: usize) -> Option<Rectangle> {
    layout.columns().get(index).map(|column| column.rect)
}
