#![forbid(unsafe_code)]

//! Pure mock-rio auto-start layout editor.
//!
//! The editor models selected auto-start apps as dummy windows on a preview
//! canvas.  It performs no process, file, service, network, or window-manager
//! I/O; every interaction is a deterministic state transition, and
//! [`LayoutEditor::startup_windows`] emits `services.desktop.startupWindows`
//! entries validated by `r9-desktop-config`.

use std::fmt;

use r9_nixcfg::r9_desktop_config::{
    DesktopError, GeometryValue, MAX_GEOMETRY_OFFSET, MAX_STARTUP_COMMAND_BYTES,
    MAX_STARTUP_LABEL_BYTES, MAX_STARTUP_WINDOWS, StartupWindow, validate_startup_windows,
};

pub const MAX_WINDOWS: usize = MAX_STARTUP_WINDOWS;
pub const MAX_WORKSPACE: i64 = 64;

pub const WARNING_CLAMPED_TO_BOUNDS: &str = "window clamped to canvas bounds";
pub const WARNING_MIN_SIZE_ENFORCED: &str = "minimum window size enforced";
pub const WARNING_WINDOW_NOT_FOUND: &str = "window not found";
pub const WARNING_NO_FOCUSED_WINDOW: &str = "no focused window";
pub const WARNING_UNKNOWN_RESOLUTION: &str = "unknown resolution";

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ResolutionPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub width: i64,
    pub height: i64,
}

impl ResolutionPreset {
    pub fn aspect_ratio(&self) -> (i64, i64) {
        let g = gcd(self.width.max(1), self.height.max(1));
        (self.width.max(1) / g, self.height.max(1) / g)
    }

    pub fn is_portrait(&self) -> bool {
        self.height > self.width
    }

    pub fn resolve_rect(&self, window: &StartupWindow) -> LayoutRect {
        resolve_startup_rect(self.width, self.height, window)
    }
}

pub const RESOLUTION_PRESETS: [ResolutionPreset; 6] = [
    ResolutionPreset { id: "1280x800", label: "1280 x 800 (16:10)", width: 1280, height: 800 },
    ResolutionPreset { id: "1920x1080", label: "1920 x 1080 (16:9)", width: 1920, height: 1080 },
    ResolutionPreset { id: "2560x1440", label: "2560 x 1440 (16:9)", width: 2560, height: 1440 },
    ResolutionPreset { id: "3840x2160", label: "3840 x 2160 (16:9)", width: 3840, height: 2160 },
    ResolutionPreset {
        id: "1080x1920",
        label: "1080 x 1920 portrait (9:16)",
        width: 1080,
        height: 1920,
    },
    ResolutionPreset {
        id: "800x1280",
        label: "800 x 1280 portrait (10:16)",
        width: 800,
        height: 1280,
    },
];

pub const DEFAULT_RESOLUTION_INDEX: usize = 1;

fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct LayoutRect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl LayoutRect {
    pub const fn new(x: i64, y: i64, width: i64, height: i64) -> Self {
        Self { x, y, width, height }
    }

    pub const fn right(self) -> i64 {
        self.x + self.width
    }

    pub const fn bottom(self) -> i64 {
        self.y + self.height
    }

    pub const fn contains(self, x: i64, y: i64) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupApp {
    pub id: String,
    pub name: String,
    pub command: String,
}

impl StartupApp {
    pub fn new(id: impl Into<String>, name: impl Into<String>, command: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into(), command: command.into() }
    }

    pub fn label(&self) -> &str {
        &self.name
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DummyWindow {
    pub id: WindowId,
    pub app_id: String,
    pub label: String,
    pub command: String,
    pub rect: LayoutRect,
    pub workspace: i64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GeometryMode {
    Normalized,
    Pixels,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InteractionMode {
    Move,
    Resize,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LayoutKey {
    Tab,
    BackTab,
    Left,
    Right,
    Up,
    Down,
    ToggleResizeMode,
    ToggleGridSnap,
    Raise,
    Lower,
    CycleZOrder,
    WorkspaceNext,
    WorkspacePrev,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditResult {
    pub changed: bool,
    pub focus: Option<WindowId>,
    pub warnings: Vec<String>,
}

impl EditResult {
    pub fn new(changed: bool, focus: Option<WindowId>, warnings: Vec<String>) -> Self {
        Self { changed, focus, warnings }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutError {
    TooManyWindows { max: usize },
    DuplicateAppId { app_id: String },
    InvalidAppId,
    InvalidCommand,
    InvalidWorkspace { workspace: i64 },
    Schema(DesktopError),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::TooManyWindows { max } => {
                write!(f, "at most {max} startup windows are supported")
            }
            LayoutError::DuplicateAppId { app_id } => {
                write!(f, "auto-start app {app_id:?} is already in the layout")
            }
            LayoutError::InvalidAppId => {
                f.write_str("auto-start app id must be 1..=128 bytes without control characters")
            }
            LayoutError::InvalidCommand => {
                f.write_str("auto-start command must be 1..=256 bytes without control characters")
            }
            LayoutError::InvalidWorkspace { workspace } => {
                write!(f, "workspace {workspace} is outside 0..={MAX_WORKSPACE}")
            }
            LayoutError::Schema(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for LayoutError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutConfig {
    pub grid_width: i64,
    pub grid_height: i64,
    pub keyboard_step: i64,
    pub min_window_width: i64,
    pub min_window_height: i64,
    pub max_windows: usize,
    pub default_width_percent: i64,
    pub default_height_percent: i64,
    pub default_margin: i64,
    pub default_cascade: i64,
    pub resize_grip: i64,
    pub workspace_count: i64,
    pub snap_to_grid: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            grid_width: 16,
            grid_height: 16,
            keyboard_step: 16,
            min_window_width: 160,
            min_window_height: 100,
            max_windows: MAX_WINDOWS,
            default_width_percent: 40,
            default_height_percent: 35,
            default_margin: 24,
            default_cascade: 32,
            resize_grip: 12,
            workspace_count: 4,
            snap_to_grid: false,
        }
    }
}

impl LayoutConfig {
    fn sanitized(mut self) -> Self {
        self.grid_width = self.grid_width.clamp(1, 1024);
        self.grid_height = self.grid_height.clamp(1, 1024);
        self.keyboard_step = self.keyboard_step.clamp(1, 1024);
        self.min_window_width = self.min_window_width.clamp(1, MAX_GEOMETRY_OFFSET);
        self.min_window_height = self.min_window_height.clamp(1, MAX_GEOMETRY_OFFSET);
        self.max_windows = self.max_windows.clamp(1, MAX_WINDOWS);
        self.default_width_percent = self.default_width_percent.clamp(1, 100);
        self.default_height_percent = self.default_height_percent.clamp(1, 100);
        self.default_margin = self.default_margin.clamp(0, 4096);
        self.default_cascade = self.default_cascade.clamp(0, 1024);
        self.resize_grip = self.resize_grip.clamp(0, 256);
        self.workspace_count = self.workspace_count.clamp(1, MAX_WORKSPACE);
        self
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum DragHandle {
    Move,
    Resize { left: bool, right: bool, top: bool, bottom: bool },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct DragState {
    window: WindowId,
    handle: DragHandle,
    start_x: i64,
    start_y: i64,
    start_rect: LayoutRect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutEditor {
    config: LayoutConfig,
    resolution_index: usize,
    geometry_mode: GeometryMode,
    interaction_mode: InteractionMode,
    grid_snap: bool,
    windows: Vec<DummyWindow>,
    z_order: Vec<WindowId>,
    focused: Option<WindowId>,
    next_id: u32,
    drag: Option<DragState>,
}

impl Default for LayoutEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutEditor {
    pub fn new() -> Self {
        Self::with_config(LayoutConfig::default())
    }

    pub fn with_config(config: LayoutConfig) -> Self {
        let config = config.sanitized();
        let grid_snap = config.snap_to_grid;
        Self {
            config,
            resolution_index: DEFAULT_RESOLUTION_INDEX,
            geometry_mode: GeometryMode::Normalized,
            interaction_mode: InteractionMode::Move,
            grid_snap,
            windows: Vec::new(),
            z_order: Vec::new(),
            focused: None,
            next_id: 1,
            drag: None,
        }
    }

    pub fn config(&self) -> &LayoutConfig {
        &self.config
    }

    pub fn resolution(&self) -> ResolutionPreset {
        RESOLUTION_PRESETS[self.resolution_index]
    }

    pub fn resolution_index(&self) -> usize {
        self.resolution_index
    }

    pub fn resolution_presets() -> &'static [ResolutionPreset] {
        &RESOLUTION_PRESETS
    }

    pub fn canvas_width(&self) -> i64 {
        self.resolution().width
    }

    pub fn canvas_height(&self) -> i64 {
        self.resolution().height
    }

    pub fn aspect_ratio(&self) -> (i64, i64) {
        self.resolution().aspect_ratio()
    }

    pub fn geometry_mode(&self) -> GeometryMode {
        self.geometry_mode
    }

    pub fn interaction_mode(&self) -> InteractionMode {
        self.interaction_mode
    }

    pub fn grid_snap(&self) -> bool {
        self.grid_snap
    }

    pub fn windows(&self) -> &[DummyWindow] {
        &self.windows
    }

    pub fn z_order(&self) -> &[WindowId] {
        &self.z_order
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.focused
    }

    pub fn selected(&self) -> Option<WindowId> {
        self.focused
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn window(&self, id: WindowId) -> Option<&DummyWindow> {
        self.windows.iter().find(|window| window.id == id)
    }

    pub fn window_by_app(&self, app_id: &str) -> Option<&DummyWindow> {
        self.windows.iter().find(|window| window.app_id == app_id)
    }

    pub fn focused_window(&self) -> Option<&DummyWindow> {
        self.focused.and_then(|id| self.window(id))
    }

    pub fn windows_in_workspace(&self, workspace: i64) -> Vec<WindowId> {
        self.windows
            .iter()
            .filter(|window| window.workspace == workspace)
            .map(|window| window.id)
            .collect()
    }

    pub fn add_app(&mut self, app: StartupApp) -> Result<WindowId, LayoutError> {
        self.validate_new_app(&app)?;
        let label = normalize_label(&app.name, &app.id);
        let id = WindowId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        let slot = self.windows.len();
        let rect = self.default_rect_for_slot(slot);
        self.windows.push(DummyWindow {
            id,
            app_id: app.id,
            label,
            command: app.command,
            rect,
            workspace: 0,
        });
        self.z_order.push(id);
        self.focused = Some(id);
        self.drag = None;
        Ok(id)
    }

    fn validate_new_app(&self, app: &StartupApp) -> Result<(), LayoutError> {
        if app.id.is_empty() || app.id.len() > 128 || has_control(&app.id) {
            return Err(LayoutError::InvalidAppId);
        }
        if self.windows.iter().any(|window| window.app_id == app.id) {
            return Err(LayoutError::DuplicateAppId { app_id: app.id.clone() });
        }
        if app.command.is_empty()
            || app.command.len() > MAX_STARTUP_COMMAND_BYTES
            || has_control(&app.command)
        {
            return Err(LayoutError::InvalidCommand);
        }
        if self.windows.len() >= self.config.max_windows || self.windows.len() >= MAX_WINDOWS {
            return Err(LayoutError::TooManyWindows {
                max: self.config.max_windows.min(MAX_WINDOWS),
            });
        }
        Ok(())
    }

    pub fn default_rect_for_slot(&self, slot: usize) -> LayoutRect {
        let width = self.canvas_width();
        let height = self.canvas_height();
        let (min_width, min_height) = self.effective_min_size();
        let window_width =
            (width * self.config.default_width_percent / 100).clamp(min_width, width);
        let window_height =
            (height * self.config.default_height_percent / 100).clamp(min_height, height);
        let max_x = (width - window_width).max(0);
        let max_y = (height - window_height).max(0);
        let margin_x = self.config.default_margin.min(max_x);
        let margin_y = self.config.default_margin.min(max_y);
        let step = self.config.default_cascade;
        let (x, y) = if step == 0 {
            (margin_x, margin_y)
        } else {
            let cols = (max_x - margin_x) / step + 1;
            let rows = (max_y - margin_y) / step + 1;
            let slot = i64::try_from(slot).unwrap_or(i64::MAX);
            let col = slot % cols;
            let row = (slot / cols) % rows;
            (margin_x + col * step, margin_y + row * step)
        };
        LayoutRect::new(x, y, window_width, window_height)
    }

    pub fn remove_window(&mut self, id: WindowId) -> EditResult {
        let Some(index) = self.index_of(id) else {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        };
        self.windows.remove(index);
        self.z_order.retain(|window| *window != id);
        if self.drag.is_some_and(|drag| drag.window == id) {
            self.drag = None;
        }
        if self.focused == Some(id) {
            self.focused =
                self.windows.get(index).or_else(|| self.windows.last()).map(|window| window.id);
        }
        EditResult::new(true, self.focused, Vec::new())
    }

    pub fn remove_app(&mut self, app_id: &str) -> EditResult {
        let ids: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|window| window.app_id == app_id)
            .map(|window| window.id)
            .collect();
        if ids.is_empty() {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        }
        for id in ids {
            self.remove_window(id);
        }
        EditResult::new(true, self.focused, Vec::new())
    }

    pub fn select_window(&mut self, id: WindowId) -> EditResult {
        if self.index_of(id).is_none() {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        }
        let changed = self.focused != Some(id);
        self.focused = Some(id);
        EditResult::new(changed, self.focused, Vec::new())
    }

    pub fn focus_next(&mut self) -> EditResult {
        self.step_focus(1)
    }

    pub fn focus_prev(&mut self) -> EditResult {
        self.step_focus(-1)
    }

    fn step_focus(&mut self, delta: isize) -> EditResult {
        if self.windows.is_empty() {
            let changed = self.focused.is_some();
            self.focused = None;
            return EditResult::new(changed, self.focused, Vec::new());
        }
        let count = self.windows.len() as isize;
        let current =
            self.focused.and_then(|id| self.windows.iter().position(|window| window.id == id));
        let next = match current {
            Some(index) => (index as isize + delta).rem_euclid(count) as usize,
            None if delta >= 0 => 0,
            None => (count - 1) as usize,
        };
        let id = self.windows[next].id;
        let changed = self.focused != Some(id);
        self.focused = Some(id);
        EditResult::new(changed, self.focused, Vec::new())
    }

    pub fn move_window(&mut self, id: WindowId, dx: i64, dy: i64) -> EditResult {
        let Some(index) = self.index_of(id) else {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        };
        let old = self.windows[index].rect;
        let (rect, warnings) = self.apply_move(old, dx, dy);
        let changed = rect != old;
        if changed {
            self.windows[index].rect = rect;
        }
        EditResult::new(changed, self.focused, warnings)
    }

    pub fn resize_window(&mut self, id: WindowId, dw: i64, dh: i64) -> EditResult {
        let Some(index) = self.index_of(id) else {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        };
        let old = self.windows[index].rect;
        let (rect, warnings) = self.apply_resize(old, dw, dh);
        let changed = rect != old;
        if changed {
            self.windows[index].rect = rect;
        }
        EditResult::new(changed, self.focused, warnings)
    }

    pub fn place_window(&mut self, id: WindowId, rect: LayoutRect) -> EditResult {
        let Some(index) = self.index_of(id) else {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        };
        let old = self.windows[index].rect;
        let (rect, warnings) = self.apply_place(rect);
        let changed = rect != old;
        if changed {
            self.windows[index].rect = rect;
        }
        EditResult::new(changed, self.focused, warnings)
    }

    pub fn nudge_focused(&mut self, dx: i64, dy: i64) -> EditResult {
        match self.focused {
            Some(id) => self.move_window(id, dx, dy),
            None => EditResult::new(false, None, vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]),
        }
    }

    pub fn resize_focused(&mut self, dw: i64, dh: i64) -> EditResult {
        match self.focused {
            Some(id) => self.resize_window(id, dw, dh),
            None => EditResult::new(false, None, vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]),
        }
    }

    pub fn raise_window(&mut self, id: WindowId) -> EditResult {
        let Some(position) = self.z_order.iter().position(|window| *window == id) else {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        };
        if position + 1 == self.z_order.len() {
            return EditResult::new(false, self.focused, Vec::new());
        }
        self.z_order.remove(position);
        self.z_order.push(id);
        EditResult::new(true, self.focused, Vec::new())
    }

    pub fn lower_window(&mut self, id: WindowId) -> EditResult {
        let Some(position) = self.z_order.iter().position(|window| *window == id) else {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        };
        if position == 0 {
            return EditResult::new(false, self.focused, Vec::new());
        }
        self.z_order.remove(position);
        self.z_order.insert(0, id);
        EditResult::new(true, self.focused, Vec::new())
    }

    pub fn cycle_z_order(&mut self) -> EditResult {
        if self.z_order.len() <= 1 {
            return EditResult::new(false, self.focused, Vec::new());
        }
        self.z_order.rotate_left(1);
        EditResult::new(true, self.focused, Vec::new())
    }

    pub fn set_workspace(
        &mut self,
        id: WindowId,
        workspace: i64,
    ) -> Result<EditResult, LayoutError> {
        if !(0..=MAX_WORKSPACE).contains(&workspace) {
            return Err(LayoutError::InvalidWorkspace { workspace });
        }
        let Some(index) = self.index_of(id) else {
            return Ok(EditResult::new(
                false,
                self.focused,
                vec![WARNING_WINDOW_NOT_FOUND.to_owned()],
            ));
        };
        let changed = self.windows[index].workspace != workspace;
        self.windows[index].workspace = workspace;
        Ok(EditResult::new(changed, self.focused, Vec::new()))
    }

    pub fn cycle_workspace(&mut self, id: WindowId, delta: i64) -> EditResult {
        let Some(index) = self.index_of(id) else {
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        };
        let count = self.config.workspace_count.clamp(1, MAX_WORKSPACE);
        let current = self.windows[index].workspace;
        let slot = current.clamp(0, count);
        let next = (slot + delta).rem_euclid(count + 1);
        let changed = next != current;
        self.windows[index].workspace = next;
        EditResult::new(changed, self.focused, Vec::new())
    }

    pub fn set_resolution_index(&mut self, index: usize) -> EditResult {
        let Some(&next) = RESOLUTION_PRESETS.get(index) else {
            return EditResult::new(
                false,
                self.focused,
                vec![WARNING_UNKNOWN_RESOLUTION.to_owned()],
            );
        };
        if index == self.resolution_index {
            return EditResult::new(false, self.focused, Vec::new());
        }
        let old = self.resolution();
        self.drag = None;
        self.resolution_index = index;
        let mut warnings = Vec::new();
        for window_index in 0..self.windows.len() {
            let scaled = scale_rect(
                self.windows[window_index].rect,
                old.width,
                old.height,
                next.width,
                next.height,
            );
            let (rect, window_warnings) = self.apply_place(scaled);
            merge_warnings(&mut warnings, &window_warnings);
            self.windows[window_index].rect = rect;
        }
        EditResult::new(true, self.focused, warnings)
    }

    pub fn set_resolution_id(&mut self, id: &str) -> EditResult {
        let Some(index) = RESOLUTION_PRESETS.iter().position(|preset| preset.id == id) else {
            return EditResult::new(
                false,
                self.focused,
                vec![WARNING_UNKNOWN_RESOLUTION.to_owned()],
            );
        };
        self.set_resolution_index(index)
    }

    pub fn cycle_resolution(&mut self) -> EditResult {
        let next = (self.resolution_index + 1) % RESOLUTION_PRESETS.len();
        self.set_resolution_index(next)
    }

    pub fn set_geometry_mode(&mut self, mode: GeometryMode) -> EditResult {
        let changed = self.geometry_mode != mode;
        self.geometry_mode = mode;
        EditResult::new(changed, self.focused, Vec::new())
    }

    pub fn toggle_geometry_mode(&mut self) -> EditResult {
        let next = match self.geometry_mode {
            GeometryMode::Normalized => GeometryMode::Pixels,
            GeometryMode::Pixels => GeometryMode::Normalized,
        };
        self.set_geometry_mode(next)
    }

    pub fn set_interaction_mode(&mut self, mode: InteractionMode) -> EditResult {
        let changed = self.interaction_mode != mode;
        self.interaction_mode = mode;
        self.drag = None;
        EditResult::new(changed, self.focused, Vec::new())
    }

    pub fn toggle_resize_mode(&mut self) -> EditResult {
        let next = match self.interaction_mode {
            InteractionMode::Move => InteractionMode::Resize,
            InteractionMode::Resize => InteractionMode::Move,
        };
        self.set_interaction_mode(next)
    }

    pub fn set_grid_snap(&mut self, enabled: bool) -> EditResult {
        let changed = self.grid_snap != enabled;
        self.grid_snap = enabled;
        EditResult::new(changed, self.focused, Vec::new())
    }

    pub fn toggle_grid_snap(&mut self) -> EditResult {
        self.set_grid_snap(!self.grid_snap)
    }

    pub fn pointer_down(&mut self, x: i64, y: i64) -> EditResult {
        self.drag = None;
        let Some(id) = self.hit_test(x, y) else {
            let changed = self.focused.is_some();
            self.focused = None;
            return EditResult::new(changed, self.focused, Vec::new());
        };
        let changed = self.focused != Some(id);
        self.focused = Some(id);
        let rect = self.windows[self.index_of(id).expect("hit window exists")].rect;
        let handle = self.hit_handle(rect, x, y);
        self.drag =
            Some(DragState { window: id, handle, start_x: x, start_y: y, start_rect: rect });
        EditResult::new(changed, self.focused, Vec::new())
    }

    pub fn pointer_move(&mut self, x: i64, y: i64) -> EditResult {
        let Some(drag) = self.drag else {
            return EditResult::new(false, self.focused, Vec::new());
        };
        let Some(index) = self.index_of(drag.window) else {
            self.drag = None;
            return EditResult::new(false, self.focused, vec![WARNING_WINDOW_NOT_FOUND.to_owned()]);
        };
        let (rect, warnings) = self.drag_rect(&drag, x, y);
        let old = self.windows[index].rect;
        let changed = rect != old;
        if changed {
            self.windows[index].rect = rect;
        }
        EditResult::new(changed, self.focused, warnings)
    }

    pub fn pointer_up(&mut self, _x: i64, _y: i64) -> EditResult {
        self.drag = None;
        EditResult::new(false, self.focused, Vec::new())
    }

    pub fn handle_key(&mut self, key: LayoutKey) -> EditResult {
        match key {
            LayoutKey::Tab => self.focus_next(),
            LayoutKey::BackTab => self.focus_prev(),
            LayoutKey::Left => self.keyboard_arrow(-1, 0),
            LayoutKey::Right => self.keyboard_arrow(1, 0),
            LayoutKey::Up => self.keyboard_arrow(0, -1),
            LayoutKey::Down => self.keyboard_arrow(0, 1),
            LayoutKey::ToggleResizeMode => self.toggle_resize_mode(),
            LayoutKey::ToggleGridSnap => self.toggle_grid_snap(),
            LayoutKey::Raise => self.focused_z_action(true),
            LayoutKey::Lower => self.focused_z_action(false),
            LayoutKey::CycleZOrder => self.cycle_z_order(),
            LayoutKey::WorkspaceNext => self.focused_workspace_cycle(1),
            LayoutKey::WorkspacePrev => self.focused_workspace_cycle(-1),
            LayoutKey::Delete => match self.focused {
                Some(id) => self.remove_window(id),
                None => EditResult::new(false, None, vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]),
            },
        }
    }

    fn keyboard_arrow(&mut self, x_direction: i64, y_direction: i64) -> EditResult {
        let step = self.config.keyboard_step.max(1);
        match self.interaction_mode {
            InteractionMode::Move => self.nudge_focused(x_direction * step, y_direction * step),
            InteractionMode::Resize => self.resize_focused(x_direction * step, y_direction * step),
        }
    }

    fn focused_z_action(&mut self, raise: bool) -> EditResult {
        match self.focused {
            Some(id) if raise => self.raise_window(id),
            Some(id) => self.lower_window(id),
            None => EditResult::new(false, None, vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]),
        }
    }

    fn focused_workspace_cycle(&mut self, delta: i64) -> EditResult {
        match self.focused {
            Some(id) => self.cycle_workspace(id, delta),
            None => EditResult::new(false, None, vec![WARNING_NO_FOCUSED_WINDOW.to_owned()]),
        }
    }

    pub fn startup_windows(&self) -> Vec<StartupWindow> {
        self.windows.iter().map(|window| self.emit_window(window)).collect()
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        let windows = self.startup_windows();
        validate_startup_windows(&windows).map_err(LayoutError::Schema)
    }

    pub fn startup_windows_checked(&self) -> Result<Vec<StartupWindow>, LayoutError> {
        let windows = self.startup_windows();
        validate_startup_windows(&windows).map_err(LayoutError::Schema)?;
        Ok(windows)
    }

    fn emit_window(&self, window: &DummyWindow) -> StartupWindow {
        let geometry = match self.geometry_mode {
            GeometryMode::Normalized => {
                let rect = window.rect;
                let x = percent_of(rect.x, self.canvas_width());
                let y = percent_of(rect.y, self.canvas_height());
                let width = percent_of(rect.width, self.canvas_width()).clamp(1, 100);
                let height = percent_of(rect.height, self.canvas_height()).clamp(1, 100);
                (
                    GeometryValue::Text(format!("{x}%")),
                    GeometryValue::Text(format!("{y}%")),
                    GeometryValue::Text(format!("{width}%")),
                    GeometryValue::Text(format!("{height}%")),
                )
            }
            GeometryMode::Pixels => {
                let rect = window.rect;
                (
                    GeometryValue::Px(rect.x),
                    GeometryValue::Px(rect.y),
                    GeometryValue::Px(rect.width),
                    GeometryValue::Px(rect.height),
                )
            }
        };
        StartupWindow {
            command: window.command.clone(),
            x: geometry.0,
            y: geometry.1,
            width: geometry.2,
            height: geometry.3,
            label: Some(window.label.clone()),
            workspace: window.workspace,
        }
    }

    fn effective_min_size(&self) -> (i64, i64) {
        (
            self.config.min_window_width.clamp(1, self.canvas_width().max(1)),
            self.config.min_window_height.clamp(1, self.canvas_height().max(1)),
        )
    }

    fn index_of(&self, id: WindowId) -> Option<usize> {
        self.windows.iter().position(|window| window.id == id)
    }

    fn hit_test(&self, x: i64, y: i64) -> Option<WindowId> {
        self.z_order
            .iter()
            .rev()
            .copied()
            .find(|id| self.window(*id).is_some_and(|window| window.rect.contains(x, y)))
    }

    fn hit_handle(&self, rect: LayoutRect, x: i64, y: i64) -> DragHandle {
        let grip_x = self.config.resize_grip.min(rect.width / 4).max(0);
        let grip_y = self.config.resize_grip.min(rect.height / 4).max(0);
        let left = grip_x > 0 && x < rect.x + grip_x;
        let right = grip_x > 0 && x >= rect.right() - grip_x;
        let top = grip_y > 0 && y < rect.y + grip_y;
        let bottom = grip_y > 0 && y >= rect.bottom() - grip_y;
        if left || right || top || bottom {
            DragHandle::Resize { left, right, top, bottom }
        } else {
            DragHandle::Move
        }
    }

    fn apply_move(&self, rect: LayoutRect, dx: i64, dy: i64) -> (LayoutRect, Vec<String>) {
        let mut warnings = Vec::new();
        let mut x = rect.x.saturating_add(dx);
        let mut y = rect.y.saturating_add(dy);
        if self.grid_snap {
            x = snap_to_grid(x, self.config.grid_width);
            y = snap_to_grid(y, self.config.grid_height);
        }
        let max_x = (self.canvas_width() - rect.width).max(0);
        let max_y = (self.canvas_height() - rect.height).max(0);
        if x < 0 || x > max_x || y < 0 || y > max_y {
            add_warning(&mut warnings, WARNING_CLAMPED_TO_BOUNDS);
        }
        let x = x.clamp(0, max_x);
        let y = y.clamp(0, max_y);
        (LayoutRect::new(x, y, rect.width, rect.height), warnings)
    }

    fn apply_resize(&self, rect: LayoutRect, dw: i64, dh: i64) -> (LayoutRect, Vec<String>) {
        let mut warnings = Vec::new();
        let (min_width, min_height) = self.effective_min_size();
        let max_width = (self.canvas_width() - rect.x).max(1);
        let max_height = (self.canvas_height() - rect.y).max(1);
        let mut width = rect.width.saturating_add(dw);
        let mut height = rect.height.saturating_add(dh);
        if self.grid_snap {
            width = snap_to_grid(width, self.config.grid_width);
            height = snap_to_grid(height, self.config.grid_height);
        }
        if width < min_width || height < min_height {
            add_warning(&mut warnings, WARNING_MIN_SIZE_ENFORCED);
        }
        if width > max_width || height > max_height {
            add_warning(&mut warnings, WARNING_CLAMPED_TO_BOUNDS);
        }
        let width = width.clamp(min_width.min(max_width), max_width);
        let height = height.clamp(min_height.min(max_height), max_height);
        (LayoutRect::new(rect.x, rect.y, width, height), warnings)
    }

    fn apply_place(&self, requested: LayoutRect) -> (LayoutRect, Vec<String>) {
        let mut warnings = Vec::new();
        let canvas_width = self.canvas_width();
        let canvas_height = self.canvas_height();
        let (min_width, min_height) = self.effective_min_size();
        if requested.width < min_width || requested.height < min_height {
            add_warning(&mut warnings, WARNING_MIN_SIZE_ENFORCED);
        }
        if requested.width > canvas_width || requested.height > canvas_height {
            add_warning(&mut warnings, WARNING_CLAMPED_TO_BOUNDS);
        }
        let width = requested.width.clamp(min_width.min(canvas_width), canvas_width);
        let height = requested.height.clamp(min_height.min(canvas_height), canvas_height);
        let max_x = (canvas_width - width).max(0);
        let max_y = (canvas_height - height).max(0);
        if requested.x < 0 || requested.x > max_x || requested.y < 0 || requested.y > max_y {
            add_warning(&mut warnings, WARNING_CLAMPED_TO_BOUNDS);
        }
        let x = requested.x.clamp(0, max_x);
        let y = requested.y.clamp(0, max_y);
        (LayoutRect::new(x, y, width, height), warnings)
    }

    fn drag_rect(
        &self,
        drag: &DragState,
        pointer_x: i64,
        pointer_y: i64,
    ) -> (LayoutRect, Vec<String>) {
        let dx = pointer_x.saturating_sub(drag.start_x);
        let dy = pointer_y.saturating_sub(drag.start_y);
        let start = drag.start_rect;
        match drag.handle {
            DragHandle::Move => self.apply_move(start, dx, dy),
            DragHandle::Resize { left, right, top, bottom } => {
                let mut warnings = Vec::new();
                let (min_width, min_height) = self.effective_min_size();
                let mut new_left = start.x;
                let mut new_right = start.right();
                let mut new_top = start.y;
                let mut new_bottom = start.bottom();
                if right {
                    new_right = start.right().saturating_add(dx);
                    if self.grid_snap {
                        new_right = snap_to_grid(new_right, self.config.grid_width);
                    }
                } else if left {
                    new_left = start.x.saturating_add(dx);
                    if self.grid_snap {
                        new_left = snap_to_grid(new_left, self.config.grid_width);
                    }
                }
                if bottom {
                    new_bottom = start.bottom().saturating_add(dy);
                    if self.grid_snap {
                        new_bottom = snap_to_grid(new_bottom, self.config.grid_height);
                    }
                } else if top {
                    new_top = start.y.saturating_add(dy);
                    if self.grid_snap {
                        new_top = snap_to_grid(new_top, self.config.grid_height);
                    }
                }
                let mut min_enforced = false;
                if new_right - new_left < min_width {
                    min_enforced = true;
                    if left {
                        new_left = new_right - min_width;
                    } else {
                        new_right = new_left + min_width;
                    }
                }
                if new_bottom - new_top < min_height {
                    min_enforced = true;
                    if top {
                        new_top = new_bottom - min_height;
                    } else {
                        new_bottom = new_top + min_height;
                    }
                }
                let mut clamped = false;
                if new_left < 0 {
                    new_left = 0;
                    clamped = true;
                }
                if new_right > self.canvas_width() {
                    new_right = self.canvas_width();
                    clamped = true;
                }
                if new_top < 0 {
                    new_top = 0;
                    clamped = true;
                }
                if new_bottom > self.canvas_height() {
                    new_bottom = self.canvas_height();
                    clamped = true;
                }
                if min_enforced {
                    add_warning(&mut warnings, WARNING_MIN_SIZE_ENFORCED);
                }
                if clamped {
                    add_warning(&mut warnings, WARNING_CLAMPED_TO_BOUNDS);
                }
                (
                    LayoutRect::new(new_left, new_top, new_right - new_left, new_bottom - new_top),
                    warnings,
                )
            }
        }
    }
}

pub fn normalize_label(raw: &str, fallback: &str) -> String {
    fn clean(raw: &str) -> String {
        let mut out = String::new();
        let mut pending_space = false;
        for ch in raw.chars() {
            if ch.is_control() || ch.is_whitespace() {
                pending_space = true;
            } else {
                if pending_space && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
                out.push(ch);
            }
        }
        out
    }
    let mut text = clean(raw);
    if text.is_empty() {
        text = clean(fallback);
    }
    if text.is_empty() {
        text = "window".to_owned();
    }
    if text.len() > MAX_STARTUP_LABEL_BYTES {
        let mut end = MAX_STARTUP_LABEL_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    while text.ends_with(' ') {
        text.pop();
    }
    if text.is_empty() { "window".to_owned() } else { text }
}

fn has_control(value: &str) -> bool {
    value.bytes().any(|byte| byte < 0x20 || byte == 0x7F)
}

fn add_warning(warnings: &mut Vec<String>, warning: &str) {
    if !warnings.iter().any(|existing| existing == warning) {
        warnings.push(warning.to_owned());
    }
}

fn merge_warnings(target: &mut Vec<String>, source: &[String]) {
    for warning in source {
        add_warning(target, warning);
    }
}

fn snap_to_grid(value: i64, grid: i64) -> i64 {
    if grid <= 1 {
        return value;
    }
    let remainder = value.rem_euclid(grid);
    let base = value - remainder;
    if remainder * 2 >= grid { base + grid } else { base }
}

fn percent_of(value: i64, total: i64) -> i64 {
    if total <= 0 {
        return 0;
    }
    ((value * 100 + total / 2) / total).clamp(0, 100)
}

fn scale_value(value: i64, from: i64, to: i64) -> i64 {
    if from <= 0 {
        return value;
    }
    (value * to + from / 2) / from
}

fn scale_rect(
    rect: LayoutRect,
    old_width: i64,
    old_height: i64,
    width: i64,
    height: i64,
) -> LayoutRect {
    LayoutRect::new(
        scale_value(rect.x, old_width, width),
        scale_value(rect.y, old_height, height),
        scale_value(rect.width, old_width, width).max(1),
        scale_value(rect.height, old_height, height).max(1),
    )
}

fn signed_offset(rest: &str) -> i64 {
    if rest.is_empty() {
        return 0;
    }
    if let Some(digits) = rest.strip_prefix('+') {
        digits.parse::<i64>().unwrap_or(0)
    } else if let Some(digits) = rest.strip_prefix('-') {
        -digits.parse::<i64>().unwrap_or(0)
    } else {
        0
    }
}

fn text_percent(text: &str) -> Option<i64> {
    text.strip_suffix('%')?.parse::<i64>().ok()
}

fn split_anchor(text: &str, anchors: &[&str]) -> Option<(usize, i64)> {
    for (index, anchor) in anchors.iter().enumerate() {
        if let Some(rest) = text.strip_prefix(*anchor)
            && (rest.is_empty() || rest.starts_with('+') || rest.starts_with('-'))
        {
            return Some((index, signed_offset(rest)));
        }
    }
    None
}

fn resolve_size(value: &GeometryValue, dimension: i64) -> i64 {
    let raw = match value {
        GeometryValue::Px(n) => *n,
        GeometryValue::Text(text) => {
            if let Some(rest) = text.strip_prefix("full") {
                dimension + signed_offset(rest)
            } else if let Some(percent) = text_percent(text) {
                dimension * percent / 100
            } else {
                dimension
            }
        }
    };
    raw.clamp(1, dimension.max(1))
}

fn resolve_x(value: &GeometryValue, screen_width: i64, width: i64) -> i64 {
    match value {
        GeometryValue::Px(n) => *n,
        GeometryValue::Text(text) => {
            if let Some(percent) = text_percent(text) {
                screen_width * percent / 100
            } else if let Some((anchor, offset)) = split_anchor(text, &["left", "center", "right"])
            {
                match anchor {
                    0 => offset,
                    1 => (screen_width - width) / 2 + offset,
                    _ => screen_width - width + offset,
                }
            } else {
                0
            }
        }
    }
}

fn resolve_y(value: &GeometryValue, screen_height: i64, height: i64) -> i64 {
    match value {
        GeometryValue::Px(n) => *n,
        GeometryValue::Text(text) => {
            if let Some(percent) = text_percent(text) {
                screen_height * percent / 100
            } else if let Some((anchor, offset)) = split_anchor(text, &["top", "middle", "bottom"])
            {
                match anchor {
                    0 => offset,
                    1 => (screen_height - height) / 2 + offset,
                    _ => screen_height - height + offset,
                }
            } else {
                0
            }
        }
    }
}

/// Resolve a startup window against a screen using Contract C / rio semantics.
pub fn resolve_startup_rect(
    screen_width: i64,
    screen_height: i64,
    window: &StartupWindow,
) -> LayoutRect {
    let screen_width = screen_width.max(1);
    let screen_height = screen_height.max(1);
    let width = resolve_size(&window.width, screen_width);
    let height = resolve_size(&window.height, screen_height);
    let x = resolve_x(&window.x, screen_width, width).clamp(0, (screen_width - width).max(0));
    let y = resolve_y(&window.y, screen_height, height).clamp(0, (screen_height - height).max(0));
    LayoutRect::new(x, y, width, height)
}
