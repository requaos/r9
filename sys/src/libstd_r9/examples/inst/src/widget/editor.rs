#![forbid(unsafe_code)]

//! Frontend seam for the pure mock-rio Positions editor.
//!
//! The layout model itself lives in `inst::layout_editor` (Agent D2).  The
//! default implementation below wraps it directly, converts between
//! `WizardCore`'s `StartupPlacement`/`startupWindows` model and D2 windows,
//! and performs no I/O.  Tests can still inject a mock via
//! [`PositionsEditorFactory`].

use std::rc::Rc;

use r9_nixcfg::r9_desktop_config::{GeometryValue, StartupWindow};

use crate::layout_editor::{
    EditResult as LayoutEditResult, GeometryMode, LayoutEditor, LayoutKey, StartupApp,
};
use crate::model::StartupPlacement;

use super::flow::placement_from_startup_window;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorApp {
    pub id: String,
    pub name: String,
    pub command: String,
    pub package: String,
}

impl EditorApp {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        command: impl Into<String>,
        package: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            command: command.into(),
            package: package.into(),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EditorKey {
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
    CycleResolution,
    ToggleGeometryMode,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorResult {
    pub changed: bool,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorWindowView {
    pub id: u32,
    pub label: String,
    pub command: String,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    pub workspace: i64,
    pub focused: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorCanvasView {
    pub width: i64,
    pub height: i64,
    pub resolution: String,
    pub geometry_mode: String,
    pub interaction_mode: String,
    pub grid_snap: bool,
    pub focused: Option<u32>,
    pub windows: Vec<EditorWindowView>,
    pub notice: Option<String>,
}

impl Default for EditorCanvasView {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            resolution: "1920x1080".to_owned(),
            geometry_mode: "normalized".to_owned(),
            interaction_mode: "move".to_owned(),
            grid_snap: false,
            focused: None,
            windows: Vec::new(),
            notice: None,
        }
    }
}

pub trait PositionsEditor {
    fn title(&self) -> &str {
        "Positions"
    }

    fn canvas(&self) -> EditorCanvasView;

    fn handle_key(&mut self, key: EditorKey) -> EditorResult;

    fn pointer_down(&mut self, x: i64, y: i64) -> EditorResult;

    fn pointer_move(&mut self, x: i64, y: i64) -> EditorResult;

    fn pointer_up(&mut self, x: i64, y: i64) -> EditorResult;

    fn startup_windows(&self) -> Vec<StartupWindow>;

    fn validate(&self) -> Result<(), String> {
        Ok(())
    }

    /// Optional lossless placement export (app id, label, workspace,
    /// normalized/pixel geometry and z-order).
    fn startup_placements(&self) -> Result<Option<Vec<StartupPlacement>>, String> {
        Ok(None)
    }
}

pub type PositionsEditorFactory =
    Rc<dyn Fn(Vec<EditorApp>, Vec<StartupWindow>) -> Box<dyn PositionsEditor>>;

/// Real positions editor backed by Agent D2's pure [`LayoutEditor`].
pub struct LayoutPositionsEditor {
    editor: LayoutEditor,
    apps: Vec<EditorApp>,
    windows: Vec<StartupWindow>,
}

impl LayoutPositionsEditor {
    pub fn new(apps: Vec<EditorApp>, seed_windows: Vec<StartupWindow>) -> Self {
        let mut editor = LayoutEditor::new();
        let any_pixels = seed_windows.iter().any(|window| {
            matches!(
                (&window.x, &window.y, &window.width, &window.height),
                (
                    GeometryValue::Px(_),
                    GeometryValue::Px(_),
                    GeometryValue::Px(_),
                    GeometryValue::Px(_)
                )
            )
        });
        if any_pixels {
            let _ = editor.set_geometry_mode(GeometryMode::Pixels);
        }
        let mut ordered: Vec<&EditorApp> = Vec::new();
        for window in &seed_windows {
            if let Some(app) =
                apps.iter().find(|app| app.command == window.command && !ordered.iter().any(|seen| seen.id == app.id))
            {
                ordered.push(app);
            }
        }
        for app in &apps {
            if !ordered.iter().any(|seen| seen.id == app.id) {
                ordered.push(app);
            }
        }
        for app in ordered {
            let seed = seed_windows
                .iter()
                .find(|window| window.command == app.command);
            let label = seed
                .and_then(|window| window.label.clone())
                .unwrap_or_else(|| app.name.clone());
            let Ok(id) = editor.add_app(StartupApp::new(app.id.clone(), label, app.command.clone()))
            else {
                continue;
            };
            if let Some(window) = seed {
                let rect = editor.resolution().resolve_rect(window);
                let _ = editor.place_window(id, rect);
                let _ = editor.set_workspace(id, window.workspace);
            }
        }
        // Preserve seed z-order when possible by selecting windows in order.
        if let Some(first) = editor.windows().first().map(|window| window.id) {
            let _ = editor.select_window(first);
        }
        Self { editor, apps, windows: seed_windows }
    }

    pub fn with_placements(apps: Vec<EditorApp>, placements: &[StartupPlacement]) -> Self {
        let windows: Vec<StartupWindow> = placements
            .iter()
            .filter_map(|placement| placement.to_startup_window().ok())
            .collect();
        Self::new(apps, windows)
    }

    pub fn layout(&self) -> &LayoutEditor {
        &self.editor
    }

    fn convert_result(&self, result: LayoutEditResult) -> EditorResult {
        EditorResult { changed: result.changed, warnings: result.warnings }
    }
}

impl PositionsEditor for LayoutPositionsEditor {
    fn title(&self) -> &str {
        "Positions — mock rio desktop"
    }

    fn canvas(&self) -> EditorCanvasView {
        let resolution = self.editor.resolution();
        let focused = self.editor.focused();
        let selected = self.editor.selected();
        EditorCanvasView {
            width: resolution.width,
            height: resolution.height,
            resolution: resolution.label.to_owned(),
            geometry_mode: match self.editor.geometry_mode() {
                GeometryMode::Normalized => "normalized".to_owned(),
                GeometryMode::Pixels => "pixels".to_owned(),
            },
            interaction_mode: match self.editor.interaction_mode() {
                crate::layout_editor::InteractionMode::Move => "move".to_owned(),
                crate::layout_editor::InteractionMode::Resize => "resize".to_owned(),
            },
            grid_snap: self.editor.grid_snap(),
            focused: focused.map(|id| id.0),
            windows: self
                .editor
                .windows()
                .iter()
                .map(|window| EditorWindowView {
                    id: window.id.0,
                    label: window.label.clone(),
                    command: window.command.clone(),
                    x: window.rect.x,
                    y: window.rect.y,
                    width: window.rect.width,
                    height: window.rect.height,
                    workspace: window.workspace,
                    focused: focused == Some(window.id),
                    selected: selected == Some(window.id),
                })
                .collect(),
            notice: None,
        }
    }

    fn handle_key(&mut self, key: EditorKey) -> EditorResult {
        let result = match key {
            EditorKey::CycleResolution => self.editor.cycle_resolution(),
            EditorKey::ToggleGeometryMode => self.editor.toggle_geometry_mode(),
            EditorKey::Tab => self.editor.handle_key(LayoutKey::Tab),
            EditorKey::BackTab => self.editor.handle_key(LayoutKey::BackTab),
            EditorKey::Left => self.editor.handle_key(LayoutKey::Left),
            EditorKey::Right => self.editor.handle_key(LayoutKey::Right),
            EditorKey::Up => self.editor.handle_key(LayoutKey::Up),
            EditorKey::Down => self.editor.handle_key(LayoutKey::Down),
            EditorKey::ToggleResizeMode => self.editor.handle_key(LayoutKey::ToggleResizeMode),
            EditorKey::ToggleGridSnap => self.editor.handle_key(LayoutKey::ToggleGridSnap),
            EditorKey::Raise => self.editor.handle_key(LayoutKey::Raise),
            EditorKey::Lower => self.editor.handle_key(LayoutKey::Lower),
            EditorKey::CycleZOrder => self.editor.handle_key(LayoutKey::CycleZOrder),
            EditorKey::WorkspaceNext => self.editor.handle_key(LayoutKey::WorkspaceNext),
            EditorKey::WorkspacePrev => self.editor.handle_key(LayoutKey::WorkspacePrev),
            EditorKey::Delete => self.editor.handle_key(LayoutKey::Delete),
        };
        self.convert_result(result)
    }

    fn pointer_down(&mut self, x: i64, y: i64) -> EditorResult {
        let result = self.editor.pointer_down(x, y);
        self.convert_result(result)
    }

    fn pointer_move(&mut self, x: i64, y: i64) -> EditorResult {
        let result = self.editor.pointer_move(x, y);
        self.convert_result(result)
    }

    fn pointer_up(&mut self, x: i64, y: i64) -> EditorResult {
        let result = self.editor.pointer_up(x, y);
        self.convert_result(result)
    }

    fn startup_windows(&self) -> Vec<StartupWindow> {
        self.editor.startup_windows()
    }

    fn validate(&self) -> Result<(), String> {
        self.editor.validate().map_err(|error| error.to_string())
    }

    fn startup_placements(&self) -> Result<Option<Vec<StartupPlacement>>, String> {
        let startup = self.editor.startup_windows();
        let windows = self.editor.windows();
        let mut placements = Vec::with_capacity(startup.len());
        for (index, window) in windows.iter().enumerate() {
            let Some(serialized) = startup.get(index) else { continue };
            let mut placement = placement_from_startup_window(serialized, &self.apps, 0)?;
            placement.app_id = Some(window.app_id.clone());
            placement.label = Some(window.label.clone());
            placement.workspace = window.workspace;
            placement.set_z_order(
                self.editor
                    .z_order()
                    .iter()
                    .position(|id| *id == window.id)
                    .unwrap_or(index) as u32,
            );
            placement.validate()?;
            placements.push(placement);
        }
        placements.sort_by_key(|placement| placement.z_order);
        let _ = &self.windows;
        Ok(Some(placements))
    }
}

/// Default factory used when no injected test editor is supplied.
pub fn default_positions_factory() -> PositionsEditorFactory {
    Rc::new(|apps, windows| Box::new(LayoutPositionsEditor::new(apps, windows)))
}
