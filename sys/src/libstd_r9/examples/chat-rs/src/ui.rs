#![forbid(unsafe_code)]

//! The `r9-gpui` chat room view.
//!
//! The view is a pure model plus a scene builder: room list, scrollable
//! transcript, compose bar, keyboard and Plan 9 chord handling.  A mock
//! presenter can drive it in host tests with no display hardware.

use std::collections::{BTreeMap, BTreeSet};

use r9_desktop_config::{ColorRole, Rgba};
use r9_draw::{Color, Rectangle};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive};
use r9_gpui::theme::{Theme, ThemeWatcher, to_draw_color};
use r9_gpui::{
    Chord, KeyDownEvent, MouseButton, MouseDownEvent, PresentedFrame, PresenterError,
    ScenePresenter, ScrollWheelEvent,
};

use crate::model::{Message, Principal, RoomInfo};
use crate::srv::MemberPerms;

/// The left sidebar width.
pub const SIDEBAR_W: i32 = 224;
/// The conversation header height.
pub const HEADER_H: i32 = 40;
/// The compose bar height.
pub const COMPOSE_H: i32 = 52;
/// One room row.
pub const ROOM_ROW_H: i32 = 30;
/// One collapsed message card.
pub const MESSAGE_H: i32 = 56;
/// The transcript and compose padding.
pub const PAD: i32 = 10;

/// How much of the `Sweep` danger role is tinted into `WindowBg` for the
/// denied/status banner background.
pub const DANGER_TINT_PERCENT: u32 = 35;
/// How much of the `IdleBorder` role is tinted into `WindowBg` for the compose
/// input surface.
pub const INPUT_TINT_PERCENT: u32 = 15;

/// Chat scene colors derived from the shared desktop [`Theme`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ChatColors {
    pub bg: Color,
    pub sidebar_bg: Color,
    pub panel_bg: Color,
    pub card_other: Color,
    pub card_self: Color,
    pub accent: Color,
    pub muted: Color,
    pub text: Color,
    pub border: Color,
    pub danger: Color,
    pub danger_text: Color,
    pub input_bg: Color,
}

impl ChatColors {
    /// Map the shared palette roles to the chat scene.
    pub fn from_theme(theme: &Theme) -> Self {
        let window_bg = theme.rgba(ColorRole::WindowBg);
        let danger = mix_rgba(window_bg, theme.rgba(ColorRole::Sweep), DANGER_TINT_PERCENT);
        let input_bg = mix_rgba(window_bg, theme.rgba(ColorRole::IdleBorder), INPUT_TINT_PERCENT);
        Self {
            bg: theme.color(ColorRole::WindowBg),
            sidebar_bg: theme.color(ColorRole::TitleBg),
            panel_bg: theme.color(ColorRole::MenuBg),
            card_other: theme.color(ColorRole::MenuItemBg),
            card_self: theme.color(ColorRole::SelectionBg),
            accent: theme.color(ColorRole::FocusBorder),
            muted: theme.color(ColorRole::TitleIdle),
            text: theme.color(ColorRole::WindowFg),
            border: theme.color(ColorRole::IdleBorder),
            danger: to_draw_color(danger),
            danger_text: to_draw_color(theme.contrast_text(danger)),
            input_bg: to_draw_color(input_bg),
        }
    }
}

/// Linear blend of `tint` over `base` by `percent` (0..=100), rounded half up.
fn mix_rgba(base: Rgba, tint: Rgba, percent: u32) -> Rgba {
    let p = percent.min(100);
    let mix = |b: u8, t: u8| ((b as u32 * (100 - p) + t as u32 * p + 50) / 100) as u8;
    Rgba { r: mix(base.r, tint.r), g: mix(base.g, tint.g), b: mix(base.b, tint.b), a: 0xFF }
}

/// Poll a live [`ThemeWatcher`] and apply any changed theme to `ui`.
/// Returns `true` when the workspace theme changed and the scene should be
/// redrawn.
pub fn poll_theme(ui: &mut ChatWorkspace, watcher: &mut ThemeWatcher) -> bool {
    match watcher.poll() {
        Some(theme) => {
            ui.set_theme(theme);
            true
        }
        None => false,
    }
}

/// A room row in the sidebar.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoomView {
    /// Room metadata.
    pub info: RoomInfo,
    /// Unread message count.
    pub unread: usize,
    /// Whether the server denied this principal.
    pub denied: bool,
}

/// What a key or chord asks the client to do.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChatAction {
    /// Nothing.
    None,
    /// Post the body to the room.
    Send { room: String, body: String },
    /// The active room changed.
    SelectRoom(String),
    /// Copy the text to `/dev/snarf`.
    Copy(String),
    /// Plumb the text.
    Plumb(String),
    /// Leave the client.
    Quit,
}

/// The geometry of one rendered transcript card.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MessageRow {
    /// The index into the active transcript.
    pub index: usize,
    /// The card rectangle.
    pub rect: Rectangle,
}

/// The computed chat geometry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatLayout {
    /// The sidebar.
    pub sidebar: Rectangle,
    /// The conversation header.
    pub header: Rectangle,
    /// The transcript viewport.
    pub transcript: Rectangle,
    /// The compose bar.
    pub compose: Rectangle,
    /// The room rows.
    pub room_rows: Vec<Rectangle>,
    /// The visible message cards.
    pub message_rows: Vec<MessageRow>,
    /// The scrollbar track.
    pub scrollbar: Rectangle,
    /// The scrollbar thumb.
    pub scroll_thumb: Rectangle,
}

/// The chat view model.
#[derive(Clone, Debug)]
pub struct ChatWorkspace {
    /// The local identity.
    pub local_user: Principal,
    /// Rooms in sidebar order.
    pub rooms: Vec<RoomView>,
    /// The active sidebar index.
    pub active: usize,
    /// Transcripts by room.
    pub transcripts: BTreeMap<String, Vec<Message>>,
    /// Rooms the policy denied.
    pub denied: BTreeSet<String>,
    /// The compose buffer.
    pub input: String,
    /// The compose cursor, in runes.
    pub cursor: usize,
    /// The first visible message.
    pub scroll: usize,
    /// The logical width.
    pub width: i32,
    /// The logical height.
    pub height: i32,
    /// A one-line status or error banner.
    pub status: Option<String>,
    /// The resolved desktop theme used by [`Self::build_scene`].
    pub theme: Theme,
}

impl ChatWorkspace {
    /// An empty workspace.
    pub fn new(local_user: Principal, width: i32, height: i32) -> Self {
        Self {
            local_user,
            rooms: Vec::new(),
            active: 0,
            transcripts: BTreeMap::new(),
            denied: BTreeSet::new(),
            input: String::new(),
            cursor: 0,
            scroll: 0,
            width: width.max(320),
            height: height.max(240),
            status: None,
            theme: Theme::classic(),
        }
    }

    /// Replace the theme used for subsequent scenes.
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// Set the theme as a builder.
    pub fn with_theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self
    }

    /// The current theme.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Replace the visible room list.
    pub fn set_rooms(&mut self, rooms: Vec<RoomInfo>) {
        self.rooms = rooms
            .into_iter()
            .map(|info| {
                let denied = self.denied.contains(&info.name);
                RoomView { info, unread: 0, denied }
            })
            .collect();
        if self.active >= self.rooms.len() {
            self.active = self.rooms.len().saturating_sub(1);
        }
        self.scroll = 0;
    }

    /// The active room, if any.
    pub fn active_room(&self) -> Option<&RoomView> {
        self.rooms.get(self.active)
    }

    /// The active room name.
    pub fn active_room_name(&self) -> Option<&str> {
        self.active_room().map(|room| room.info.name.as_str())
    }

    /// Select a room by name.
    pub fn select_room(&mut self, name: &str) -> bool {
        if let Some(index) = self.rooms.iter().position(|room| room.info.name == name) {
            self.active = index;
            self.scroll = 0;
            if let Some(room) = self.rooms.get_mut(index) {
                room.unread = 0;
            }
            true
        } else {
            false
        }
    }

    /// Cycle rooms by `delta`.
    pub fn select_next(&mut self, delta: isize) -> Option<String> {
        if self.rooms.is_empty() {
            return None;
        }
        let count = self.rooms.len() as isize;
        self.active = (self.active as isize + delta).rem_euclid(count) as usize;
        self.scroll = 0;
        if let Some(room) = self.rooms.get_mut(self.active) {
            room.unread = 0;
        }
        self.active_room_name().map(str::to_owned)
    }

    /// Replace one transcript.
    pub fn set_transcript(&mut self, room: &str, messages: Vec<Message>) {
        let active = self.active_room_name() == Some(room);
        self.transcripts.insert(room.to_owned(), messages);
        if active {
            self.scroll = self.scroll.min(self.max_scroll());
        }
    }

    /// Append a message to its room.
    pub fn push_message(&mut self, message: Message) {
        let active = self.active_room_name() == Some(message.room.as_str());
        let room = message.room.clone();
        let from_self = self.local_user.uid() == Some(message.uid);
        self.transcripts.entry(room.clone()).or_default().push(message);
        if !active {
            if let Some(view) = self.rooms.iter_mut().find(|view| view.info.name == room) {
                view.unread = view.unread.saturating_add(1);
            }
        } else if !from_self {
            self.scroll = self.max_scroll();
        }
    }

    /// Latch a policy rejection.
    pub fn mark_denied(&mut self, room: &str, reason: impl Into<String>) {
        self.denied.insert(room.to_owned());
        if let Some(view) = self.rooms.iter_mut().find(|view| view.info.name == room) {
            view.denied = true;
        }
        self.status = Some(reason.into());
    }

    /// The active transcript.
    pub fn active_messages(&self) -> &[Message] {
        self.active_room_name()
            .and_then(|room| self.transcripts.get(room))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The largest useful scroll offset.
    pub fn max_scroll(&self) -> usize {
        self.active_messages().len().saturating_sub(1)
    }

    /// Scroll by `delta` messages, clamping at the ends.
    pub fn scroll_by(&mut self, delta: isize) {
        let max = self.active_messages().len().saturating_sub(1);
        self.scroll = (self.scroll as isize + delta).clamp(0, max as isize) as usize;
    }

    /// The cursor as a character index.
    fn clamp_cursor(&mut self) {
        self.cursor = self.cursor.min(self.input.chars().count());
    }

    fn insert_text(&mut self, text: &str) {
        let byte = char_to_byte(&self.input, self.cursor);
        self.input.insert_str(byte, text);
        self.cursor += text.chars().count();
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = char_to_byte(&self.input, self.cursor - 1);
        let end = char_to_byte(&self.input, self.cursor);
        self.input.replace_range(start..end, "");
        self.cursor -= 1;
    }

    /// Feed one translated `/dev/cons` key.
    pub fn handle_key(&mut self, event: &KeyDownEvent) -> ChatAction {
        self.clamp_cursor();
        let key = event.keystroke.key.as_str();
        let control = event.keystroke.modifiers.control;
        let shift = event.keystroke.modifiers.shift;
        match key {
            "enter" if shift => {
                self.insert_text("\n");
                ChatAction::None
            }
            "enter" => self.submit(),
            "backspace" => {
                self.backspace();
                ChatAction::None
            }
            "delete" => {
                if self.cursor < self.input.chars().count() {
                    let start = char_to_byte(&self.input, self.cursor);
                    let end = char_to_byte(&self.input, self.cursor + 1);
                    self.input.replace_range(start..end, "");
                }
                ChatAction::None
            }
            "left" => {
                self.cursor = self.cursor.saturating_sub(1);
                ChatAction::None
            }
            "right" => {
                self.cursor = (self.cursor + 1).min(self.input.chars().count());
                ChatAction::None
            }
            "home" => {
                self.cursor = 0;
                ChatAction::None
            }
            "end" => {
                self.cursor = self.input.chars().count();
                ChatAction::None
            }
            "up" => {
                self.scroll_by(-1);
                ChatAction::None
            }
            "down" => {
                self.scroll_by(1);
                ChatAction::None
            }
            "pageup" => {
                self.scroll_by(-8);
                ChatAction::None
            }
            "pagedown" => {
                self.scroll_by(8);
                ChatAction::None
            }
            "tab" => {
                let delta = if shift { -1 } else { 1 };
                self.select_next(delta).map_or(ChatAction::None, ChatAction::SelectRoom)
            }
            "escape" => {
                self.input.clear();
                self.cursor = 0;
                ChatAction::None
            }
            "q" if control => ChatAction::Quit,
            digit if control && digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
                let index = digit.as_bytes()[0].saturating_sub(b'1') as usize;
                if index < self.rooms.len() {
                    self.active = index;
                    self.scroll = 0;
                    if let Some(room) = self.rooms.get_mut(index) {
                        room.unread = 0;
                    }
                    ChatAction::SelectRoom(self.rooms[index].info.name.clone())
                } else {
                    ChatAction::None
                }
            }
            _ => {
                if let Some(text) = &event.text
                    && !text.is_empty()
                    && !text.chars().any(|ch| ch.is_control())
                {
                    self.insert_text(text);
                }
                ChatAction::None
            }
        }
    }

    /// Feed one 49-byte mouse packet translated by `r9-gpui`.
    pub fn handle_mouse(&mut self, event: &MouseDownEvent) -> ChatAction {
        if event.button != MouseButton::Left {
            return ChatAction::None;
        }
        let layout = self.layout();
        for (index, row) in layout.room_rows.iter().enumerate() {
            if row.contains(event.position.to_i32()) {
                self.active = index;
                self.scroll = 0;
                if let Some(room) = self.rooms.get_mut(index) {
                    room.unread = 0;
                }
                return ChatAction::SelectRoom(self.rooms[index].info.name.clone());
            }
        }
        if layout.transcript.contains(event.position.to_i32()) {
            let visible = layout.message_rows.len().max(1);
            let step = visible / 3;
            if event.position.y.0 as i32 > layout.transcript.min.y + layout.transcript.dy() / 2 {
                self.scroll_by(step.max(1) as isize);
            } else {
                self.scroll_by(-(step.max(1) as isize));
            }
        }
        ChatAction::None
    }

    /// Feed a scroll wheel event.
    pub fn handle_scroll(&mut self, event: &ScrollWheelEvent) {
        let lines = match event.delta {
            r9_gpui::ScrollDelta::Lines { y, .. } => y.round() as isize,
            r9_gpui::ScrollDelta::Pixels { y, .. } => (y / 16.0).round() as isize,
        };
        self.scroll_by(lines);
    }

    /// Feed a 3-button chord.  `1+2` copies, `1+3` pastes, `2` sends and
    /// `3` plumbs the newest visible message.
    pub fn handle_chord(&mut self, chord: Chord, snarf: &str) -> ChatAction {
        match chord {
            Chord::Exec => self.submit(),
            Chord::Snarf => {
                let text = self
                    .active_messages()
                    .last()
                    .map(|message| message.body.clone())
                    .unwrap_or_else(|| self.input.clone());
                if text.is_empty() { ChatAction::None } else { ChatAction::Copy(text) }
            }
            Chord::Paste => {
                self.insert_text(snarf);
                ChatAction::None
            }
            Chord::Plumb => {
                let text = self
                    .active_messages()
                    .last()
                    .map(|message| message.body.clone())
                    .unwrap_or_default();
                if text.is_empty() { ChatAction::None } else { ChatAction::Plumb(text) }
            }
        }
    }

    fn submit(&mut self) -> ChatAction {
        let Some(room) = self.active_room_name().map(str::to_owned) else {
            return ChatAction::None;
        };
        if self.denied.contains(&room) {
            self.status = Some(String::from("access denied: room policy rejected this principal"));
            return ChatAction::None;
        }
        let body = self.input.trim_end_matches(['\n', '\r']).to_owned();
        if body.is_empty() {
            return ChatAction::None;
        }
        self.input.clear();
        self.cursor = 0;
        self.status = None;
        ChatAction::Send { room, body }
    }

    /// The current layout, in logical pixels.
    pub fn layout(&self) -> ChatLayout {
        let width = self.width.max(320);
        let height = self.height.max(240);
        let sidebar = Rectangle::from_coords(0, 0, SIDEBAR_W, height);
        let header = Rectangle::from_coords(SIDEBAR_W, 0, width, HEADER_H);
        let compose =
            Rectangle::from_coords(SIDEBAR_W, (height - COMPOSE_H).max(HEADER_H), width, height);
        let transcript = Rectangle::from_coords(SIDEBAR_W, HEADER_H, width - 14, compose.min.y);
        let room_rows = (0..self.rooms.len())
            .map(|index| {
                Rectangle::from_coords(
                    PAD,
                    HEADER_H + PAD + index as i32 * ROOM_ROW_H,
                    SIDEBAR_W - PAD,
                    HEADER_H + PAD + index as i32 * ROOM_ROW_H + ROOM_ROW_H - 4,
                )
            })
            .collect();
        let mut_rows = self.transcript_rows(transcript);
        let scrollbar =
            Rectangle::from_coords(width - 12, HEADER_H + 4, width - 4, compose.min.y - 4);
        let thumb_h = if self.active_messages().is_empty() {
            scrollbar.dy().max(1)
        } else {
            let visible = mut_rows.len().max(1) as f32;
            let total = self.active_messages().len().max(1) as f32;
            ((scrollbar.dy() as f32 * (visible / total)).round() as i32)
                .clamp(18, scrollbar.dy().max(18))
        };
        let thumb_range = (scrollbar.dy() - thumb_h).max(0) as f32;
        let offset = if self.max_scroll() == 0 {
            0
        } else {
            (self.scroll as f32 / self.max_scroll() as f32 * thumb_range).round() as i32
        };
        let scroll_thumb = Rectangle::from_coords(
            scrollbar.min.x,
            scrollbar.min.y + offset,
            scrollbar.max.x,
            scrollbar.min.y + offset + thumb_h,
        );
        ChatLayout {
            sidebar,
            header,
            transcript,
            compose,
            room_rows,
            message_rows: mut_rows,
            scrollbar,
            scroll_thumb,
        }
    }

    fn transcript_rows(&self, transcript: Rectangle) -> Vec<MessageRow> {
        let messages = self.active_messages();
        let start = self.scroll.min(messages.len().saturating_sub(1));
        let mut rows = Vec::new();
        let mut y = transcript.min.y + PAD;
        for (index, _message) in messages.iter().enumerate().skip(start) {
            let rect = Rectangle::from_coords(
                transcript.min.x + PAD,
                y,
                transcript.max.x - PAD,
                y + MESSAGE_H,
            );
            if rect.max.y > transcript.max.y {
                break;
            }
            rows.push(MessageRow { index, rect });
            y += MESSAGE_H + 6;
        }
        rows
    }

    /// Build the next `r9-gpui` scene.
    pub fn build_scene(&self) -> Scene {
        let mut scene = Scene::new(Rectangle::from_coords(0, 0, self.width, self.height));
        let layout = self.layout();
        let colors = ChatColors::from_theme(&self.theme);
        let item_radius = self.theme.menu_item_corner_radius as f32;
        let border_width = self.theme.border_width as f32;
        let scrollbar_track_radius = self.theme.scrollbar_track_corner_radius as f32;
        let scrollbar_thumb_radius = self.theme.scrollbar_thumb_corner_radius as f32;
        for rect in [layout.sidebar, layout.header, layout.transcript, layout.compose] {
            let color = if rect == layout.sidebar {
                colors.sidebar_bg
            } else if rect == layout.transcript {
                colors.bg
            } else {
                colors.panel_bg
            };
            push_quad(&mut scene, rect, color);
        }
        push_quad(
            &mut scene,
            Rectangle::from_coords(SIDEBAR_W - 1, 0, SIDEBAR_W + 1, self.height),
            colors.border,
        );

        for (index, row) in layout.room_rows.iter().enumerate() {
            let selected = index == self.active;
            let bg = if selected { colors.card_self } else { colors.sidebar_bg };
            let border = if selected { colors.accent } else { colors.border };
            let quad = Quad::new(*row, bg)
                .with_border(border, [border_width; 4])
                .with_radius([item_radius; 4]);
            scene.push(ScenePrimitive::Quad(quad));
            push_text_line(
                &mut scene,
                Rectangle::from_coords(
                    row.min.x + 8,
                    row.min.y + 9,
                    row.max.x - 36,
                    row.min.y + 13,
                ),
                if self.rooms[index].denied { colors.danger_text } else { colors.text },
            );
            if self.rooms[index].unread > 0 {
                push_quad(
                    &mut scene,
                    Rectangle::from_coords(
                        row.max.x - 24,
                        row.min.y + 9,
                        row.max.x - 8,
                        row.min.y + 21,
                    ),
                    colors.accent,
                );
            }
            if self.rooms[index].denied {
                push_quad(
                    &mut scene,
                    Rectangle::from_coords(
                        row.max.x - 12,
                        row.min.y + 23,
                        row.max.x - 4,
                        row.min.y + 26,
                    ),
                    colors.danger_text,
                );
            }
        }

        if let Some(room) = self.active_room() {
            push_text_line(
                &mut scene,
                Rectangle::from_coords(
                    layout.header.min.x + PAD,
                    layout.header.min.y + 12,
                    layout.header.max.x - PAD,
                    layout.header.min.y + 16,
                ),
                colors.text,
            );
            push_text_line(
                &mut scene,
                Rectangle::from_coords(
                    layout.header.min.x + PAD,
                    layout.header.min.y + 24,
                    layout.header.min.x + 180,
                    layout.header.min.y + 27,
                ),
                colors.muted,
            );
            if room.denied {
                push_quad(
                    &mut scene,
                    Rectangle::from_coords(
                        layout.transcript.min.x + PAD,
                        layout.transcript.min.y + PAD,
                        layout.transcript.max.x - PAD,
                        layout.transcript.min.y + PAD + 44,
                    ),
                    colors.danger,
                );
                push_text_line(
                    &mut scene,
                    Rectangle::from_coords(
                        layout.transcript.min.x + PAD + 8,
                        layout.transcript.min.y + PAD + 18,
                        layout.transcript.max.x - PAD - 8,
                        layout.transcript.min.y + PAD + 22,
                    ),
                    colors.danger_text,
                );
            }
        }

        let messages = self.active_messages();
        for row in &layout.message_rows {
            let Some(message) = messages.get(row.index) else { continue };
            let self_message = self.local_user.uid() == Some(message.uid);
            let card = if self_message { colors.card_self } else { colors.card_other };
            let border = if self_message { colors.accent } else { colors.border };
            let quad = Quad::new(row.rect, card)
                .with_border(border, [border_width; 4])
                .with_radius([item_radius; 4]);
            scene.push(ScenePrimitive::Quad(quad));
            push_text_line(
                &mut scene,
                Rectangle::from_coords(
                    row.rect.min.x + 8,
                    row.rect.min.y + 8,
                    row.rect.max.x - 8,
                    row.rect.min.y + 12,
                ),
                if self_message { colors.accent } else { colors.muted },
            );
            let body_lines: Vec<&str> = message.body.lines().take(3).collect();
            for (line, text) in body_lines.iter().enumerate() {
                let width =
                    (text.chars().count() * 6).min((row.rect.dx() - 16).max(0) as usize) as i32;
                push_text_line(
                    &mut scene,
                    Rectangle::from_coords(
                        row.rect.min.x + 8,
                        row.rect.min.y + 22 + line as i32 * 12,
                        row.rect.min.x + 8 + width.max(24),
                        row.rect.min.y + 25 + line as i32 * 12,
                    ),
                    colors.text,
                );
            }
        }

        if let Some(ref status) = self.status {
            push_quad(
                &mut scene,
                Rectangle::from_coords(
                    SIDEBAR_W,
                    layout.compose.min.y - 22,
                    self.width,
                    layout.compose.min.y,
                ),
                colors.danger,
            );
            push_text_line(
                &mut scene,
                Rectangle::from_coords(
                    SIDEBAR_W + PAD,
                    layout.compose.min.y - 15,
                    self.width - PAD,
                    layout.compose.min.y - 11,
                ),
                colors.danger_text,
            );
            let _ = status;
        }

        let input_rect = Rectangle::from_coords(
            layout.compose.min.x + PAD,
            layout.compose.min.y + 10,
            layout.compose.max.x - 92,
            layout.compose.max.y - 10,
        );
        push_quad(&mut scene, input_rect, colors.input_bg);
        push_quad(
            &mut scene,
            Rectangle::from_coords(
                input_rect.max.x - 74,
                layout.compose.min.y + 12,
                input_rect.max.x - 10,
                layout.compose.max.y - 12,
            ),
            colors.accent,
        );
        let caret_x = input_rect.min.x
            + 6
            + (self
                .input
                .chars()
                .take(self.cursor)
                .map(|ch| if ch == '\t' { 4 } else { 1 })
                .sum::<usize>() as i32
                * 7);
        push_quad(
            &mut scene,
            Rectangle::from_coords(
                caret_x.min(input_rect.max.x - 6),
                input_rect.min.y + 6,
                (caret_x + 2).min(input_rect.max.x - 4),
                input_rect.max.y - 6,
            ),
            colors.text,
        );
        let input_lines: Vec<&str> = self.input.lines().take(2).collect();
        for (line, text) in input_lines.iter().enumerate() {
            let width =
                (text.chars().count() * 7).min((input_rect.dx() - 20).max(0) as usize) as i32;
            push_text_line(
                &mut scene,
                Rectangle::from_coords(
                    input_rect.min.x + 6,
                    input_rect.min.y + 10 + line as i32 * 11,
                    input_rect.min.x + 6 + width.max(18),
                    input_rect.min.y + 13 + line as i32 * 11,
                ),
                colors.text,
            );
        }

        push_rounded_quad(&mut scene, layout.scrollbar, colors.panel_bg, scrollbar_track_radius);
        push_rounded_quad(&mut scene, layout.scroll_thumb, colors.accent, scrollbar_thumb_radius);
        scene
    }

    /// Render through a testable presenter.
    pub fn present(
        &self,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<PresentedFrame, PresenterError> {
        presenter.resize(self.width as u32, self.height as u32)?;
        presenter.render(&self.build_scene())
    }

    /// Add a member line for the active room (used by the client).
    pub fn member_rights(perms: MemberPerms) -> &'static str {
        match (perms.read, perms.post) {
            (true, true) => "both",
            (true, false) => "read",
            (false, true) => "post",
            (false, false) => "none",
        }
    }
}

fn push_quad(scene: &mut Scene, rect: Rectangle, color: Color) {
    if !rect.is_empty() {
        scene.push(ScenePrimitive::Quad(Quad::new(rect, color)));
    }
}

fn push_rounded_quad(scene: &mut Scene, rect: Rectangle, color: Color, radius: f32) {
    if !rect.is_empty() {
        scene.push(ScenePrimitive::Quad(Quad::new(rect, color).with_radius([radius; 4])));
    }
}

fn push_text_line(scene: &mut Scene, rect: Rectangle, color: Color) {
    push_quad(scene, rect, color);
}

fn char_to_byte(text: &str, at: usize) -> usize {
    text.char_indices().nth(at).map(|(byte, _)| byte).unwrap_or(text.len())
}

trait PointI32 {
    fn to_i32(self) -> r9_draw::Point;
}

impl PointI32 for r9_gpui::Point<r9_gpui::Pixels> {
    fn to_i32(self) -> r9_draw::Point {
        r9_draw::Point::new(self.x.0.round() as i32, self.y.0.round() as i32)
    }
}
