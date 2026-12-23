#![forbid(unsafe_code)]

//! Shared `r9-gpui` scene widgets painted with real text sprites.

use r9_draw::{Color, Rectangle};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive, Underline};

use super::text::{CELL_W, TextPainter};

#[derive(Copy, Clone)]
pub struct Theme {
    pub bg: Color,
    pub sidebar_bg: Color,
    pub panel: Color,
    pub card: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub border: Color,
    pub ok: Color,
    pub warn: Color,
    pub danger_bg: Color,
    pub input_bg: Color,
    pub focus_bg: Color,
    pub selected_bg: Color,
    pub white: Color,
}

pub const DEFAULT_THEME: Theme = Theme {
    bg: Color(0xF8FA_FCFF),
    sidebar_bg: Color(0xE2E8_F0FF),
    panel: Color(0xFFFF_FFFF),
    card: Color(0xFFFF_FFFF),
    text: Color(0x0F17_2AFF),
    muted: Color(0x6474_8BFF),
    accent: Color(0x0F76_6EFF),
    border: Color(0xCBD5_E1FF),
    ok: Color(0x15_803DFF),
    warn: Color(0xB453_09FF),
    danger_bg: Color(0xFEE2_E2FF),
    input_bg: Color(0xF1F5_F9FF),
    focus_bg: Color(0xCCFB_F1FF),
    selected_bg: Color(0xDDF3_FFFF),
    white: Color::WHITE,
};

pub struct Widgets<'a> {
    scene: &'a mut Scene,
    text: &'a TextPainter,
    pub theme: Theme,
    clip: Option<Rectangle>,
}

impl<'a> Widgets<'a> {
    pub fn new(scene: &'a mut Scene, text: &'a TextPainter, theme: Theme) -> Self {
        Self { scene, text, theme, clip: None }
    }

    pub fn set_clip(&mut self, clip: Option<Rectangle>) {
        self.clip = clip;
    }

    fn visible_rect(&self, rect: Rectangle) -> Option<Rectangle> {
        match self.clip {
            Some(clip) => rect.intersect(clip),
            None => Some(rect),
        }
    }

    fn visible_clip(&self, clip: Rectangle) -> Option<Rectangle> {
        match self.clip {
            Some(outer) => clip.intersect(outer),
            None => Some(clip),
        }
    }

    pub fn scene(&mut self) -> &mut Scene {
        self.scene
    }

    pub fn text(&self) -> &TextPainter {
        self.text
    }

    pub fn fill(&mut self, rect: Rectangle, color: Color) {
        if let Some(rect) = self.visible_rect(rect)
            && !rect.is_empty()
        {
            self.scene.push(ScenePrimitive::Quad(Quad::new(rect, color)));
        }
    }

    pub fn panel(&mut self, rect: Rectangle, bg: Color, border: Color, radius: [f32; 4]) {
        let Some(rect) = self.visible_rect(rect) else { return };
        if rect.is_empty() {
            return;
        }
        let quad = Quad::new(rect, bg).with_border(border, [1.0; 4]).with_radius(radius);
        self.scene.push(ScenePrimitive::Quad(quad));
    }

    pub fn label(
        &mut self,
        clip: Rectangle,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
        scale: i32,
    ) -> i32 {
        let Some(clip) = self.visible_clip(clip) else { return x };
        self.text.draw_text(self.scene, clip, x, y, text, color, scale)
    }

    pub fn label_in_rect(
        &mut self,
        rect: Rectangle,
        text: &str,
        color: Color,
        scale: i32,
        pad_x: i32,
    ) -> i32 {
        let clip = self.clip.unwrap_or(rect);
        self.text.draw_in_rect_clipped(self.scene, rect, clip, text, color, scale, pad_x)
    }

    pub fn wrapped(&mut self, rect: Rectangle, text: &str, color: Color, scale: i32, pad_x: i32) {
        let clip = self.clip.unwrap_or(rect);
        self.text.draw_wrapped_clipped(self.scene, rect, clip, text, color, scale, pad_x);
    }

    pub fn button(
        &mut self,
        rect: Rectangle,
        label: &str,
        focused: bool,
        enabled: bool,
        danger: bool,
    ) {
        let bg = if !enabled {
            self.theme.border
        } else if danger {
            self.theme.warn
        } else if focused {
            self.theme.accent
        } else {
            self.theme.card
        };
        let fg = if !enabled {
            self.theme.muted
        } else if danger || focused {
            self.theme.white
        } else {
            self.theme.text
        };
        let border = if focused { self.theme.accent } else { self.theme.border };
        self.panel(rect, bg, border, [5.0; 4]);
        if focused {
            let ring = Rectangle::from_coords(
                rect.min.x - 1,
                rect.min.y - 1,
                rect.max.x + 1,
                rect.max.y + 1,
            );
            if let Some(ring) = self.visible_rect(ring) {
                let quad = Quad::new(ring, Color::TRANSPARENT)
                    .with_border(self.theme.accent, [2.0; 4])
                    .with_radius([6.0; 4]);
                self.scene.push(ScenePrimitive::Quad(quad));
            }
        }
        self.label_in_rect(rect, label, fg, 1, 10);
    }

    pub fn checkbox(
        &mut self,
        rect: Rectangle,
        checked: bool,
        label: &str,
        focused: bool,
        enabled: bool,
    ) {
        if focused && let Some(rect) = self.visible_rect(rect) {
            let quad = Quad::new(rect, self.theme.focus_bg)
                .with_border(self.theme.accent, [1.0; 4])
                .with_radius([4.0; 4]);
            self.scene.push(ScenePrimitive::Quad(quad));
        }
        let box_rect = Rectangle::from_coords(
            rect.min.x + 6,
            rect.min.y + (rect.dy() - 14) / 2,
            rect.min.x + 20,
            rect.min.y + (rect.dy() - 14) / 2 + 14,
        );
        self.panel(
            box_rect,
            if checked { self.theme.accent } else { self.theme.input_bg },
            if focused { self.theme.accent } else { self.theme.border },
            [2.0; 4],
        );
        if checked {
            let inner = Rectangle::from_coords(
                box_rect.min.x + 3,
                box_rect.min.y + 2,
                box_rect.max.x - 2,
                box_rect.max.y - 2,
            );
            self.label_in_rect(inner, "x", self.theme.white, 1, 0);
        }
        let text_rect =
            Rectangle::from_coords(box_rect.max.x + 8, rect.min.y, rect.max.x - 4, rect.max.y);
        let color = if enabled { self.theme.text } else { self.theme.muted };
        self.label_in_rect(text_rect, label, color, 1, 0);
    }

    /// Text field with visible cursor.  Secret callers pass only masked stars.
    #[allow(clippy::too_many_arguments)]
    pub fn text_field(
        &mut self,
        rect: Rectangle,
        label: &str,
        visible_value: &str,
        focused: bool,
        secret: bool,
        error: Option<&str>,
        cursor: Option<usize>,
    ) {
        let label_w = (label.chars().count() as i32 * CELL_W + 10).min(rect.dx() / 3).max(60);
        let label_rect =
            Rectangle::from_coords(rect.min.x, rect.min.y, rect.min.x + label_w, rect.max.y);
        self.label_in_rect(label_rect, label, self.theme.muted, 1, 6);
        let input_rect = Rectangle::from_coords(
            rect.min.x + label_w,
            rect.min.y + 2,
            rect.max.x,
            rect.max.y - 2,
        );
        self.panel(
            input_rect,
            if focused { self.theme.focus_bg } else { self.theme.input_bg },
            if focused {
                self.theme.accent
            } else if error.is_some() {
                self.theme.warn
            } else {
                self.theme.border
            },
            [4.0; 4],
        );
        let shown = if secret && !visible_value.chars().all(|ch| ch == '*' || ch == '_') {
            // Defence in depth: widgets never paint a secret even if a caller
            // accidentally hands one over.
            "*".repeat(visible_value.chars().count())
        } else {
            visible_value.to_owned()
        };
        let inner = Rectangle::from_coords(
            input_rect.min.x + 6,
            input_rect.min.y,
            input_rect.max.x - 6,
            input_rect.max.y,
        );
        let max_chars = ((inner.dx() / CELL_W).max(1)) as usize;
        let offset = if shown.chars().count() > max_chars
            && cursor.unwrap_or(shown.chars().count()) > max_chars
        {
            shown.chars().count().saturating_sub(max_chars.saturating_sub(1))
        } else {
            0
        };
        let visible: String = shown.chars().skip(offset).take(max_chars).collect();
        self.label_in_rect(inner, &visible, self.theme.text, 1, 0);
        if let Some(cursor) = cursor {
            let at = cursor.saturating_sub(offset).min(max_chars.saturating_sub(1));
            let x = inner.min.x + at as i32 * CELL_W;
            let caret = Rectangle::from_coords(x, inner.min.y + 3, x + 1, inner.max.y - 3);
            self.fill(caret, self.theme.accent);
        }
        if error.is_some()
            && let Some(underline) = self.visible_rect(Rectangle::from_coords(
                input_rect.min.x,
                input_rect.max.y,
                input_rect.max.x,
                input_rect.max.y + 2,
            ))
        {
            self.scene.push(ScenePrimitive::Underline(Underline::new(
                underline,
                self.theme.warn,
                1.0,
            )));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_row(
        &mut self,
        rect: Rectangle,
        primary: &str,
        secondary: &str,
        selected: bool,
        focused: bool,
        checked: Option<bool>,
    ) {
        let bg = if rounded_selected(selected, focused) {
            if focused { self.theme.focus_bg } else { self.theme.selected_bg }
        } else {
            self.theme.card
        };
        let border = if focused { self.theme.accent } else { self.theme.border };
        self.panel(rect, bg, border, [3.0; 4]);
        let mut x = rect.min.x + 6;
        if let Some(checked) = checked {
            let box_rect = Rectangle::from_coords(
                x,
                rect.min.y + (rect.dy() - 12) / 2,
                x + 12,
                rect.min.y + (rect.dy() - 12) / 2 + 12,
            );
            self.panel(
                box_rect,
                if checked { self.theme.accent } else { self.theme.input_bg },
                border,
                [2.0; 4],
            );
            if checked {
                self.label_in_rect(box_rect, "x", self.theme.white, 1, 2);
            }
            x += 18;
        }
        let primary_rect = Rectangle::from_coords(x, rect.min.y, rect.max.x - 4, rect.max.y);
        let width_primary = if secondary.is_empty() {
            primary_rect.dx()
        } else {
            (primary_rect.dx() * 3 / 5).max(80)
        };
        let primary_clip = Rectangle::from_coords(
            primary_rect.min.x,
            rect.min.y,
            primary_rect.min.x + width_primary,
            rect.max.y,
        );
        self.label_in_rect(primary_clip, primary, self.theme.text, 1, 0);
        if !secondary.is_empty() {
            let sec_rect = Rectangle::from_coords(
                primary_clip.max.x + 4,
                rect.min.y,
                rect.max.x - 4,
                rect.max.y,
            );
            self.label_in_rect(sec_rect, secondary, self.theme.muted, 1, 0);
        }
    }

    pub fn badge(&mut self, rect: Rectangle, text: &str, ok: bool) {
        self.panel(
            rect,
            if ok { self.theme.accent } else { self.theme.warn },
            if ok { self.theme.accent } else { self.theme.warn },
            [5.0; 4],
        );
        self.label_in_rect(rect, text, self.theme.white, 1, 8);
    }

    pub fn header(&mut self, rect: Rectangle, title: &str, subtitle: &str) {
        self.fill(rect, self.theme.white);
        let rule = Rectangle::from_coords(rect.min.x, rect.max.y - 1, rect.max.x, rect.max.y);
        self.fill(rule, self.theme.border);
        self.label_in_rect(
            Rectangle::from_coords(rect.min.x + 16, rect.min.y + 4, rect.max.x, rect.min.y + 24),
            title,
            self.theme.text,
            2,
            0,
        );
        self.label_in_rect(
            Rectangle::from_coords(rect.min.x + 16, rect.min.y + 28, rect.max.x, rect.max.y - 2),
            subtitle,
            self.theme.muted,
            1,
            0,
        );
    }
}

fn rounded_selected(selected: bool, focused: bool) -> bool {
    selected || focused
}
