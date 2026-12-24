#![forbid(unsafe_code)]

//! Shared `r9-gpui` scene widgets painted with real text sprites and the
//! installer projection of the shared desktop theme.

use r9_draw::{Color, Rectangle};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive, Shadow, Underline};

use super::text::TextPainter;
pub use super::theme::{InstShadow, Theme};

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

    pub fn fill_rounded(&mut self, rect: Rectangle, color: Color, radius: f32) {
        let Some(rect) = self.visible_rect(rect) else { return };
        if rect.is_empty() {
            return;
        }
        let quad = Quad::new(rect, color).with_radius([radius.max(0.0); 4]);
        self.scene.push(ScenePrimitive::Quad(quad));
    }

    /// Draw a panel using `window.bevel` and `effects.dropShadow`.
    pub fn panel(&mut self, rect: Rectangle, bg: Color, border: Color, radius: [f32; 4]) {
        self.panel_with(rect, bg, border, radius, self.theme.window_bevel, 1, true);
    }

    /// Draw an inner control panel using `menu.itemBevel`.
    pub fn control_panel(&mut self, rect: Rectangle, bg: Color, border: Color, radius: [f32; 4]) {
        self.panel_item(rect, bg, border, radius);
    }

    /// Draw an inner control panel using `menu.itemBevel`.
    fn panel_item(&mut self, rect: Rectangle, bg: Color, border: Color, radius: [f32; 4]) {
        self.panel_with(
            rect,
            bg,
            border,
            radius,
            self.theme.item_bevel,
            self.theme.item_bevel_thickness.max(1),
            true,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn panel_with(
        &mut self,
        rect: Rectangle,
        bg: Color,
        border: Color,
        radius: [f32; 4],
        bevel: bool,
        bevel_thickness: i32,
        with_shadow: bool,
    ) {
        let Some(rect) = self.visible_rect(rect) else { return };
        if rect.is_empty() {
            return;
        }
        if with_shadow && let Some(shadow) = self.theme.shadow {
            let bounds = Rectangle::from_coords(
                rect.min.x + shadow.offset_x - shadow.spread,
                rect.min.y + shadow.offset_y - shadow.spread,
                rect.max.x + shadow.offset_x + shadow.spread,
                rect.max.y + shadow.offset_y + shadow.spread,
            );
            if !bounds.is_empty() {
                let clip = match self.clip {
                    Some(clip) => bounds.intersect(clip),
                    None => Some(bounds),
                };
                if let Some(clip) = clip {
                    let mut primitive = Shadow::new(bounds, shadow.color, shadow.blur_radius);
                    primitive.corner_radius = radius[0].max(0.0);
                    primitive.clip = clip;
                    self.scene.push(ScenePrimitive::Shadow(primitive));
                }
            }
        }
        let border_width = [self.theme.border_width.max(0.0); 4];
        let quad = Quad::new(rect, bg).with_border(border, border_width).with_radius(radius);
        self.scene.push(ScenePrimitive::Quad(quad));
        if bevel {
            self.bevel(rect, bg, bevel_thickness);
        }
    }

    fn bevel(&mut self, rect: Rectangle, bg: Color, thickness: i32) {
        let t = thickness.max(1);
        if rect.dx() <= t * 2 || rect.dy() <= t * 2 {
            return;
        }
        let highlight = Theme::bevel_highlight(bg);
        let shadow = Theme::bevel_shadow(bg);
        self.fill(Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, rect.min.y + t), highlight);
        self.fill(Rectangle::from_coords(rect.min.x, rect.min.y, rect.min.x + t, rect.max.y), highlight);
        self.fill(Rectangle::from_coords(rect.min.x, rect.max.y - t, rect.max.x, rect.max.y), shadow);
        self.fill(Rectangle::from_coords(rect.max.x - t, rect.min.y, rect.max.x, rect.max.y), shadow);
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
        } else if danger {
            self.theme.on_warn
        } else if focused {
            self.theme.on_accent
        } else {
            self.theme.text
        };
        let border = if focused { self.theme.accent } else { self.theme.border };
        let radius = [self.theme.control_radius; 4];
        self.panel_item(rect, bg, border, radius);
        if focused {
            let ring = Rectangle::from_coords(
                rect.min.x - 1,
                rect.min.y - 1,
                rect.max.x + 1,
                rect.max.y + 1,
            );
            if let Some(ring) = self.visible_rect(ring) {
                let width = self.theme.border_width.max(1.0);
                let ring_radius = [self.theme.control_radius + 1.0; 4];
                let quad = Quad::new(ring, Color::TRANSPARENT)
                    .with_border(self.theme.accent, [width; 4])
                    .with_radius(ring_radius);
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
        let radius = [self.theme.control_radius; 4];
        if focused && let Some(rect) = self.visible_rect(rect) {
            let width = [self.theme.border_width.max(1.0); 4];
            let quad = Quad::new(rect, self.theme.focus_bg)
                .with_border(self.theme.accent, width)
                .with_radius(radius);
            self.scene.push(ScenePrimitive::Quad(quad));
        }
        let box_size = self.text.cell_height(1).clamp(12, 20);
        let box_y = rect.min.y + (rect.dy() - box_size) / 2;
        let box_rect = Rectangle::from_coords(
            rect.min.x + 6,
            box_y,
            rect.min.x + 6 + box_size,
            box_y + box_size,
        );
        let box_radius = [self.theme.control_radius.min(box_size as f32 / 2.0); 4];
        self.panel_item(
            box_rect,
            if checked { self.theme.accent } else { self.theme.input_bg },
            if focused { self.theme.accent } else { self.theme.border },
            box_radius,
        );
        if checked {
            let inner = Rectangle::from_coords(
                box_rect.min.x + 3,
                box_rect.min.y + 2,
                box_rect.max.x - 2,
                box_rect.max.y - 2,
            );
            self.label_in_rect(inner, "x", self.theme.on_accent, 1, 0);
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
        let cell_w = self.text.cell_width(1).max(1);
        let label_w =
            (self.text.text_width(label, 1) + 16).min(rect.dx() / 2).max(60);
        let label_rect =
            Rectangle::from_coords(rect.min.x, rect.min.y, rect.min.x + label_w, rect.max.y);
        self.label_in_rect(label_rect, label, self.theme.muted, 1, 6);
        let input_rect = Rectangle::from_coords(
            rect.min.x + label_w,
            rect.min.y + 2,
            rect.max.x,
            rect.max.y - 2,
        );
        let radius = [self.theme.control_radius; 4];
        self.panel_item(
            input_rect,
            if focused { self.theme.focus_bg } else { self.theme.input_bg },
            if focused {
                self.theme.accent
            } else if error.is_some() {
                self.theme.warn
            } else {
                self.theme.border
            },
            radius,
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
        let max_chars = ((inner.dx() / cell_w).max(1)) as usize;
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
            let x = inner.min.x + at as i32 * cell_w;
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
        let radius = [self.theme.control_radius; 4];
        self.panel_item(rect, bg, border, radius);
        let mut x = rect.min.x + 6;
        if let Some(checked) = checked {
            let box_size = (self.text.cell_height(1) - 2).clamp(10, 18);
            let box_y = rect.min.y + (rect.dy() - box_size) / 2;
            let box_rect =
                Rectangle::from_coords(x, box_y, x + box_size, box_y + box_size);
            let box_radius = [self.theme.control_radius.min(box_size as f32 / 2.0); 4];
            self.panel_item(
                box_rect,
                if checked { self.theme.accent } else { self.theme.input_bg },
                border,
                box_radius,
            );
            if checked {
                self.label_in_rect(box_rect, "x", self.theme.on_accent, 1, 2);
            }
            x += box_size + 6;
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
        let bg = if ok { self.theme.accent } else { self.theme.warn };
        let fg = if ok { self.theme.on_accent } else { self.theme.on_warn };
        let radius = [self.theme.control_radius; 4];
        self.panel_item(rect, bg, bg, radius);
        self.label_in_rect(rect, text, fg, 1, 8);
    }

    pub fn header(&mut self, rect: Rectangle, title: &str, subtitle: &str) {
        self.fill(rect, self.theme.header_bg);
        let rule = Rectangle::from_coords(rect.min.x, rect.max.y - 1, rect.max.x, rect.max.y);
        self.fill(rule, self.theme.border);
        let title_h = self.text.cell_height(2);
        let title_y = rect.min.y + 4;
        self.label_in_rect(
            Rectangle::from_coords(
                rect.min.x + 16,
                title_y,
                rect.max.x,
                (title_y + title_h).min(rect.max.y),
            ),
            title,
            self.theme.text,
            2,
            0,
        );
        let subtitle_y = title_y + title_h + 2;
        self.label_in_rect(
            Rectangle::from_coords(rect.min.x + 16, subtitle_y, rect.max.x, rect.max.y - 2),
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
