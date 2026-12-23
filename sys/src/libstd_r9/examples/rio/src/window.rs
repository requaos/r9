//! Window state: the per-window console ring, mouse FIFO, GPU binding and
//! virtual desktop assignment, and the manager that keeps the Z-order.

use std::collections::{BTreeMap, VecDeque};

use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;

use r9_desktop_config::ResolvedDesktop;

use crate::geometry::WindowGeometry;
use crate::mousequeue::{MouseQueue, PushOutcome, ReaderId};
use crate::vdesk::VdeskManager;

/// A window identifier: the name of its `/dev/wsys` directory.
pub type WinId = u32;

/// The classic border width; a resolved style may change it per manager.
pub const BORDER_PX: i32 = 4;
/// The title bar's height.
pub const TITLEBAR_PX: i32 = 22;
/// The smallest window the manager will make.
pub const MIN_WIN_W: i32 = 120;
/// The smallest window the manager will make, vertically.
pub const MIN_WIN_H: i32 = 80;
/// How many console bytes are kept for a reader who is behind.
pub const CONSOLE_CAPACITY: usize = 64 * 1024;
/// The desktop colour behind every window.
pub const DESKTOP_COLOR: u32 = 0x5B6E_8CFF;
/// The border of the focused window.
pub const FOCUS_BORDER: u32 = 0x2E7D_32FF;
/// The border of an unfocused window.
pub const IDLE_BORDER: u32 = 0x9E9E_9EFF;
/// The title bar background.
pub const TITLE_COLOR: u32 = 0xD6D6_D6FF;
/// The window body background.
pub const BODY_COLOR: u32 = 0xFFFF_FFFF;

/// A bounded stream of console bytes: old bytes are dropped when a reader
/// falls more than [`CONSOLE_CAPACITY`] behind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleRing {
    data: VecDeque<u8>,
    total_written: u64,
    dropped: u64,
}

impl ConsoleRing {
    /// Bytes held now.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Whether the ring holds nothing.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Every byte ever written.
    pub fn total_written(&self) -> u64 {
        self.total_written
    }

    /// Bytes discarded to keep the ring bounded.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Append output, dropping the oldest bytes past the capacity.
    pub fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.data.push_back(byte);
            self.total_written += 1;
        }
        while self.data.len() > CONSOLE_CAPACITY {
            self.data.pop_front();
            self.dropped += 1;
        }
    }

    /// Take up to `count` bytes from the front.
    pub fn read(&mut self, count: usize) -> Vec<u8> {
        let n = count.min(self.data.len());
        self.data.drain(..n).collect()
    }

    /// Read without consuming.
    pub fn snapshot(&self) -> Vec<u8> {
        self.data.iter().copied().collect()
    }
}

/// Who reads a window's mouse records.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum MouseDelivery {
    /// The `/dev/wsys` model: records queue in [`Window::mouse`].
    #[default]
    Wsys,
    /// The native desktop: records go through `WinDevShared::push_mouse`, never [`Window::mouse`].
    Native,
}

pub use r9_desktop_config::ScrollStep;

/// The read-only `scroll` file text: `N\n` or `page\n`.
pub fn scroll_file_text(step: ScrollStep) -> String {
    match step {
        ScrollStep::Lines(n) => format!("{}\n", n.max(1)),
        ScrollStep::Page => String::from("page\n"),
    }
}

/// One managed window.
#[derive(Clone, Debug)]
pub struct Window {
    /// The window's directory name.
    pub id: WinId,
    /// The title bar text.
    pub label: String,
    /// The outer rectangle, border and title bar included.
    pub rect: Rectangle,
    /// Hidden windows stay allocated but are not composited.
    pub hidden: bool,
    /// Whether this window is the keyboard focus.
    pub current: bool,
    /// `wctl scroll` / `noscroll`; parsed and stored but not yet consulted.
    pub scrolling: bool,
    /// Console output.
    pub console: ConsoleRing,
    /// Queued 49-byte mouse records (wsys model only).
    pub mouse: MouseQueue,
    /// Open `mouse` fids; the last close clears the queue.
    pub mouse_opens: u32,
    /// `consctl rawon` / `rawoff`.
    pub cons_raw: bool,
    /// `consctl holdon` / `holdoff`.
    pub cons_hold: bool,
    /// The `bind-gpu` resource, if the window is an external surface.
    pub gpu_res_id: Option<u32>,
    /// The external surface's texture width.
    pub gpu_width: u32,
    /// The external surface's texture height.
    pub gpu_height: u32,
    /// The virtual desktop the window lives on.
    pub vdesk_id: u32,
    /// Sticky windows appear on every desktop.
    pub sticky: bool,
    /// Whether clicking the window may take keyboard focus.
    pub focusable: bool,
    /// Set when the compositor must redraw it.
    pub dirty: bool,
    border_width: u32,
    corner_radius: u32,
}

impl Window {
    fn new(
        id: WinId,
        label: String,
        rect: Rectangle,
        vdesk_id: u32,
        border_width: u32,
        corner_radius: u32,
    ) -> Self {
        Self {
            id,
            label,
            rect,
            hidden: false,
            current: false,
            scrolling: false,
            console: ConsoleRing::default(),
            mouse: MouseQueue::new(),
            mouse_opens: 0,
            cons_raw: false,
            cons_hold: false,
            gpu_res_id: None,
            gpu_width: 0,
            gpu_height: 0,
            vdesk_id,
            sticky: false,
            focusable: true,
            dirty: true,
            border_width,
            corner_radius,
        }
    }

    /// The border width the manager laid this window out with.
    pub fn border_width(&self) -> u32 {
        self.border_width
    }

    /// The outer corner radius the manager laid this window out with.
    pub fn corner_radius(&self) -> u32 {
        self.corner_radius
    }

    /// The window's geometry under its manager's border width and radius.
    pub fn geometry(&self) -> WindowGeometry {
        WindowGeometry::new(self.rect, self.border_width, true).with_radius(self.corner_radius)
    }

    /// The title bar rectangle.
    pub fn titlebar_rect(&self) -> Rectangle {
        let g = self.geometry();
        g.titlebar().unwrap_or(g.inner())
    }

    /// The client content rectangle, published as the window's image.
    pub fn content_rect(&self) -> Rectangle {
        self.geometry().content()
    }

    /// Whether the window is an external `#G` surface.
    pub fn has_gpu(&self) -> bool {
        self.gpu_res_id.is_some()
    }

    /// Bind an external texture.
    pub fn bind_gpu(&mut self, res_id: u32, width: u32, height: u32) {
        self.gpu_res_id = Some(res_id);
        self.gpu_width = width.max(1);
        self.gpu_height = height.max(1);
        self.dirty = true;
    }

    /// Queue a mouse event for readers of `mouse`; with no opener only track held state.
    pub fn push_mouse(&mut self, event: &MouseEvent) -> PushOutcome {
        if self.mouse_opens == 0 {
            self.mouse.observe(event);
            return PushOutcome::Suppressed;
        }
        self.mouse.push(event)
    }

    /// Take at most the rest of one record for `reader`.
    pub fn read_mouse(&mut self, reader: ReaderId, count: usize) -> Vec<u8> {
        self.mouse.read(reader, count)
    }

    /// Note one more open of `mouse`; the first open starts from an empty queue.
    pub fn open_mouse(&mut self) {
        if self.mouse_opens == 0 {
            self.mouse.clear();
        }
        self.mouse_opens = self.mouse_opens.saturating_add(1);
    }

    /// Forget `reader`'s partial record; the last close clears the queue.
    pub fn close_mouse(&mut self, reader: ReaderId) {
        self.mouse.close_reader(reader);
        self.mouse_opens = self.mouse_opens.saturating_sub(1);
        if self.mouse_opens == 0 {
            self.mouse.clear();
        }
    }
}

/// The window manager: windows, the back-to-front Z-order, focus, the
/// snarf buffer and the virtual desktop registry.
pub struct WindowManager {
    next_id: WinId,
    screen: Rectangle,
    windows: BTreeMap<WinId, Window>,
    z_order: Vec<WinId>,
    focused: Option<WinId>,
    snarf: Vec<u8>,
    snarf_version: u64,
    mouse_delivery: MouseDelivery,
    scroll_step: ScrollStep,
    border_width: u32,
    corner_radius: u32,
    pub vdesk: VdeskManager,
}

impl WindowManager {
    /// An empty manager over `screen`, with desktop 1 named `main`.
    pub fn new(screen: Rectangle) -> Self {
        Self {
            next_id: 1,
            screen,
            windows: BTreeMap::new(),
            z_order: Vec::new(),
            focused: None,
            snarf: Vec::new(),
            snarf_version: 1,
            mouse_delivery: MouseDelivery::Wsys,
            scroll_step: ScrollStep::Lines(1),
            border_width: BORDER_PX as u32,
            corner_radius: 0,
            vdesk: VdeskManager::new(screen.dx().max(1) as u32, screen.dy().max(1) as u32),
        }
    }

    /// A manager for the native desktop, which never queues into [`Window::mouse`].
    pub fn native(screen: Rectangle) -> Self {
        let mut wm = Self::new(screen);
        wm.mouse_delivery = MouseDelivery::Native;
        wm
    }

    /// Who reads window mouse records.
    pub fn mouse_delivery(&self) -> MouseDelivery {
        self.mouse_delivery
    }

    /// Choose who reads window mouse records.
    pub fn set_mouse_delivery(&mut self, delivery: MouseDelivery) {
        self.mouse_delivery = delivery;
    }

    /// The wheel step every window's `scroll` file reports.
    pub fn scroll_step(&self) -> ScrollStep {
        self.scroll_step
    }

    /// Set the wheel step every window's `scroll` file reports.
    pub fn set_scroll_step(&mut self, step: ScrollStep) {
        self.scroll_step = step;
    }

    /// The border width every window is laid out with.
    pub fn border_width(&self) -> u32 {
        self.border_width
    }

    /// The outer corner radius every window is laid out with.
    pub fn corner_radius(&self) -> u32 {
        self.corner_radius
    }

    /// Re-lay every window under `corner_radius`, keeping focus, Z-order and ids.
    pub fn set_corner_radius(&mut self, corner_radius: u32) -> Vec<WinId> {
        self.corner_radius = corner_radius;
        let ids: Vec<WinId> = self.windows.keys().copied().collect();
        let mut changed = Vec::new();
        for id in ids {
            if let Some(window) = self.windows.get_mut(&id)
                && window.corner_radius != corner_radius
            {
                window.corner_radius = corner_radius;
                window.dirty = true;
                changed.push(id);
            }
        }
        changed
    }

    /// The smallest outer size a window may take under the border width.
    pub fn min_size(&self) -> (i32, i32) {
        WindowGeometry::new(Rectangle::default(), self.border_width, true).min_size()
    }

    /// Re-lay every window out under `border_width`, keeping focus, Z-order
    /// and ids; returns the windows whose client rect changed, each of which
    /// gets one resize record in the wsys model.
    pub fn set_border_width(&mut self, border_width: u32) -> Vec<WinId> {
        self.border_width = border_width;
        let ids: Vec<WinId> = self.windows.keys().copied().collect();
        let mut changed = Vec::new();
        for id in ids {
            let Some((rect, content)) = self.windows.get(&id).map(|w| (w.rect, w.content_rect()))
            else {
                continue;
            };
            let rect = self.clamp_outer(rect);
            let wsys = self.mouse_delivery == MouseDelivery::Wsys;
            let Some(window) = self.windows.get_mut(&id) else { continue };
            window.border_width = border_width;
            window.rect = rect;
            if window.content_rect() == content {
                continue;
            }
            window.dirty = true;
            changed.push(id);
            if wsys {
                let event = MouseEvent {
                    xy: window.content_rect().min,
                    resized: true,
                    ..MouseEvent::default()
                };
                window.push_mouse(&event);
            }
        }
        changed
    }

    /// Apply a resolved style once: border width, scroll step and damage.
    pub fn apply_style(&mut self, resolved: &ResolvedDesktop) -> Vec<WinId> {
        self.scroll_step = resolved.input.lines_per_step;
        self.set_corner_radius(resolved.window_corner_radius);
        let changed = self.set_border_width(resolved.border_width);
        self.damage_all();
        changed
    }

    /// The screen rectangle.
    pub fn screen(&self) -> Rectangle {
        self.screen
    }

    /// Resize the managed screen and re-clamp every window into the work area.
    pub fn resize_screen(&mut self, screen: Rectangle) {
        self.screen = screen.canonical();
        self.vdesk.set_screen_size(self.screen.dx().max(1) as u32, self.screen.dy().max(1) as u32);
        let ids: Vec<WinId> = self.windows.keys().copied().collect();
        for id in ids {
            if let Some(rect) = self.windows.get(&id).map(|w| w.rect) {
                self.set_geometry(id, rect);
            }
        }
    }

    /// The windows, by id.
    pub fn windows(&self) -> &BTreeMap<WinId, Window> {
        &self.windows
    }

    /// One window.
    pub fn window(&self, id: WinId) -> Option<&Window> {
        self.windows.get(&id)
    }

    /// One window, mutably.
    pub fn window_mut(&mut self, id: WinId) -> Option<&mut Window> {
        self.windows.get_mut(&id)
    }

    /// The focus.
    pub fn focused(&self) -> Option<WinId> {
        self.focused
    }

    /// The Z-order, back to front.
    pub fn z_order(&self) -> &[WinId] {
        &self.z_order
    }

    /// The snarf text.
    pub fn snarf(&self) -> &[u8] {
        &self.snarf
    }

    /// The snarf version.
    pub fn snarf_version(&self) -> u64 {
        self.snarf_version
    }

    /// Replace the snarf text.
    pub fn set_snarf(&mut self, text: Vec<u8>) {
        self.snarf = text;
        self.snarf_version = self.snarf_version.wrapping_add(1);
    }

    /// Allocate a window on the active local desktop.  A `spec` that parses
    /// as `-r x0 y0 x1 y1` (or `-minx/-miny/-dx/-dy`) sets the geometry;
    /// anything unparsable gets a cascaded default.
    pub fn alloc_window(&mut self, label: &str, spec: &str) -> WinId {
        let id = self.next_id;
        self.next_id += 1;
        let fallback = self.cascade_rect(id);
        let rect = self.clamp_outer(crate::wctl::parse_rect_flags(spec).unwrap_or(fallback));
        let vdesk_id = self.vdesk.attach_new_window(id);
        self.windows.insert(
            id,
            Window::new(
                id,
                label.to_owned(),
                rect,
                vdesk_id,
                self.border_width,
                self.corner_radius,
            ),
        );
        self.focus_and_raise(id);
        id
    }

    fn cascade_rect(&self, id: WinId) -> Rectangle {
        let step = ((id % 8) as i32) * 24;
        Rectangle::from_coords(
            48 + step,
            40 + step,
            (self.screen.max.x - 160).max(300) + step,
            (self.screen.max.y - 120).max(240) + step,
        )
    }

    /// Remove a window and hand focus to the topmost remaining visible one.
    pub fn close_window(&mut self, id: WinId) -> bool {
        let removed = self.windows.remove(&id).is_some();
        if !removed {
            return false;
        }
        self.z_order.retain(|&w| w != id);
        self.vdesk.remove_window(id);
        if self.focused == Some(id) {
            self.focused = self.topmost_visible();
            self.sync_current();
        }
        true
    }

    /// Raise and focus a window.
    pub fn focus_and_raise(&mut self, id: WinId) {
        if !self.windows.contains_key(&id) {
            return;
        }
        self.z_order.retain(|&w| w != id);
        self.z_order.push(id);
        if let Some(window) = self.windows.get_mut(&id) {
            window.hidden = false;
            window.dirty = true;
        }
        self.focused = Some(id);
        self.sync_current();
        self.vdesk.focus_within_slot(id);
    }

    fn sync_current(&mut self) {
        let focused = self.focused;
        for (&id, window) in &mut self.windows {
            window.current = focused == Some(id);
        }
    }

    /// Lower a window to the back.
    pub fn lower(&mut self, id: WinId) {
        if !self.windows.contains_key(&id) {
            return;
        }
        self.z_order.retain(|&w| w != id);
        self.z_order.insert(0, id);
    }

    /// Hide a window.
    pub fn hide_window(&mut self, id: WinId) {
        let was_focused = self.focused == Some(id);
        if let Some(window) = self.windows.get_mut(&id) {
            window.hidden = true;
            window.dirty = true;
        }
        if was_focused {
            self.focused = self.topmost_visible();
            self.sync_current();
        }
    }

    /// Show and focus a window.
    pub fn unhide_window(&mut self, id: WinId) {
        self.focus_and_raise(id);
    }

    /// Set the outer rectangle, clamped to the screen.
    pub fn set_geometry(&mut self, id: WinId, requested: Rectangle) {
        let clamped = self.clamp_outer(requested);
        let Some(window) = self.windows.get_mut(&id) else { return };
        let resized = window.rect.dx() != clamped.dx() || window.rect.dy() != clamped.dy();
        window.rect = clamped;
        window.dirty = true;
        if resized && self.mouse_delivery == MouseDelivery::Wsys {
            let event = MouseEvent {
                xy: window.content_rect().min,
                resized: true,
                ..MouseEvent::default()
            };
            window.push_mouse(&event);
        }
    }

    /// Clamp an outer rectangle to the desktop work area.
    pub fn clamp_outer(&self, rect: Rectangle) -> Rectangle {
        let rect = rect.canonical();
        let work = self.vdesk.work_area();
        let (min_w, min_h) = self.min_size();
        let max_w = (work.w as i32).max(min_w);
        let max_h = (work.h as i32).max(min_h);
        let w = rect.dx().max(min_w).min(max_w);
        let h = rect.dy().max(min_h).min(max_h);
        let left = work.x;
        let top = work.y;
        let right = (left + work.w as i32 - w).max(left);
        let bottom = (top + work.h as i32 - h).max(top);
        let x0 = rect.min.x.clamp(left, right);
        let y0 = rect.min.y.clamp(top, bottom);
        Rectangle::from_coords(x0, y0, x0 + w, y0 + h)
    }

    /// The topmost visible window, ignoring hidden ones.
    pub fn topmost_visible(&self) -> Option<WinId> {
        self.z_order
            .iter()
            .rev()
            .copied()
            .find(|id| self.windows.get(id).is_some_and(|w| !w.hidden))
    }

    /// The back-to-front draw list for the active desktop: local windows in
    /// Z-order, then sticky ones above them.
    pub fn visible_windows(&self) -> Vec<WinId> {
        let active = self.vdesk.active_slot_id();
        let mut out = Vec::new();
        for &id in &self.z_order {
            let Some(window) = self.windows.get(&id) else { continue };
            if window.hidden {
                continue;
            }
            if window.sticky || window.vdesk_id == active {
                out.push(id);
            }
        }
        // Sticky windows composite above the workspace.
        let (sticky, local): (Vec<_>, Vec<_>) =
            out.into_iter().partition(|id| self.windows.get(id).is_some_and(|w| w.sticky));
        let mut ordered = local;
        ordered.extend(sticky);
        ordered
    }

    /// The topmost visible window at a point (rounded corners excluded).
    pub fn hit_test(&self, point: Point) -> Option<WinId> {
        self.visible_windows()
            .into_iter()
            .rev()
            .find(|id| self.windows.get(id).is_some_and(|w| w.geometry().outer_contains(point)))
    }

    /// Move a window to another local desktop.
    pub fn move_to_vdesk(&mut self, id: WinId, slot: u32) -> Result<(), String> {
        if !self.windows.contains_key(&id) {
            return Err("window does not exist".into());
        }
        self.vdesk.move_window_to_slot(id, slot).map_err(str::to_owned)?;
        if let Some(window) = self.windows.get_mut(&id) {
            window.vdesk_id = slot;
            window.dirty = true;
        }
        Ok(())
    }

    /// Switch the active desktop.
    pub fn focus_vdesk(&mut self, slot: u32) -> Result<(), String> {
        self.vdesk.focus_slot(slot).map_err(str::to_owned)?;
        self.focused = self.topmost_visible();
        self.sync_current();
        Ok(())
    }

    /// Set a window's sticky flag.
    pub fn set_sticky(&mut self, id: WinId, sticky: bool) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.sticky = sticky;
            window.dirty = true;
        }
        self.vdesk.set_sticky(id, sticky);
    }

    /// Set a window's focusability.
    pub fn set_focusable(&mut self, id: WinId, focusable: bool) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.focusable = focusable;
        }
        self.vdesk.set_nofocus(id, !focusable);
    }

    /// Write console output.
    pub fn console_write(&mut self, id: WinId, bytes: &[u8]) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.console.push(bytes);
            window.dirty = true;
        }
    }

    /// Read console output.
    pub fn console_read(&mut self, id: WinId, count: usize) -> Vec<u8> {
        self.windows.get_mut(&id).map(|w| w.console.read(count)).unwrap_or_default()
    }

    /// Queue a mouse event for the wsys model; a no-op in native mode.
    pub fn mouse_event(&mut self, id: WinId, event: &MouseEvent) -> Option<PushOutcome> {
        if self.mouse_delivery != MouseDelivery::Wsys {
            return None;
        }
        self.windows.get_mut(&id).map(|window| window.push_mouse(event))
    }

    /// Mark every window dirty for the next compositor pass.
    pub fn damage_all(&mut self) {
        for window in self.windows.values_mut() {
            window.dirty = true;
        }
    }

    /// Hand focus to the topmost visible window.
    pub(crate) fn refresh_focused(&mut self) {
        self.focused = self.topmost_visible();
        self.sync_current();
    }

    /// Every window mutably; the compositor clears damage after a pass.
    pub fn windows_mut(&mut self) -> impl Iterator<Item = &mut Window> {
        self.windows.values_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_and_zero_windows_keep_content_rect_inside_outer_rect() {
        let win = Window::new(1, String::new(), Rectangle::from_coords(0, 0, 10, 10), 0, 4, 0);
        let cr = win.content_rect();
        assert!(cr.min.x >= win.rect.min.x);
        assert!(cr.max.x <= win.rect.max.x);
        assert!(cr.min.y >= win.rect.min.y);
        assert!(cr.max.y <= win.rect.max.y);
        assert!(cr.is_empty());

        let tb = win.titlebar_rect();
        assert!(tb.min.x >= win.rect.min.x);
        assert!(tb.max.x <= win.rect.max.x);
        assert!(tb.min.y >= win.rect.min.y);
        assert!(tb.max.y <= win.rect.max.y);

        let win_zero = Window::new(2, String::new(), Rectangle::from_coords(0, 0, 0, 0), 0, 4, 0);
        let cr_zero = win_zero.content_rect();
        assert_eq!(cr_zero.dx(), 0);
        assert_eq!(cr_zero.dy(), 0);
        assert!(cr_zero.max.y <= win_zero.rect.max.y);
    }
}
