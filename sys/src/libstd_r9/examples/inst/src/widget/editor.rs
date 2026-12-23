#![forbid(unsafe_code)]

//! Frontend seam for the pure mock-rio Positions editor.
//!
//! The layout model itself lives in `inst::layout_editor` (Agent D2).  This
//! module only defines what the GUI/TUI chrome needs from an injected editor
//! component: a canvas description, input dispatch, and schema-valid
//! `startupWindows` output.

use std::rc::Rc;

use r9_nixcfg::r9_desktop_config::StartupWindow;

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
        Self { id: id.into(), name: name.into(), command: command.into(), package: package.into() }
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
            width: 1280,
            height: 720,
            resolution: "1280x720".to_owned(),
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
}

pub type PositionsEditorFactory =
    Rc<dyn Fn(Vec<EditorApp>, Vec<StartupWindow>) -> Box<dyn PositionsEditor>>;

/// Fallback when no layout component has been injected yet (Wave 2 wires the
/// real editor).  It never edits geometry and reports an explicit notice.
pub struct UnavailablePositionsEditor {
    windows: Vec<StartupWindow>,
    notice: String,
}

impl UnavailablePositionsEditor {
    pub fn new(apps: Vec<EditorApp>, windows: Vec<StartupWindow>) -> Self {
        let notice = if apps.is_empty() {
            "Select auto-start apps, then wire the Positions layout editor component.".to_owned()
        } else {
            format!(
                "Positions editor component is not installed; {} selected app(s) keep default geometry.",
                apps.len()
            )
        };
        Self { windows, notice }
    }
}

impl PositionsEditor for UnavailablePositionsEditor {
    fn canvas(&self) -> EditorCanvasView {
        EditorCanvasView { notice: Some(self.notice.clone()), ..EditorCanvasView::default() }
    }

    fn handle_key(&mut self, _key: EditorKey) -> EditorResult {
        EditorResult::default()
    }

    fn pointer_down(&mut self, _x: i64, _y: i64) -> EditorResult {
        EditorResult::default()
    }

    fn pointer_move(&mut self, _x: i64, _y: i64) -> EditorResult {
        EditorResult::default()
    }

    fn pointer_up(&mut self, _x: i64, _y: i64) -> EditorResult {
        EditorResult::default()
    }

    fn startup_windows(&self) -> Vec<StartupWindow> {
        self.windows.clone()
    }
}
