#![forbid(unsafe_code)]

//! Shared pure widgets, text painting and nine-step frontend state used by
//! both `inst::gui` and `inst::tui`.

pub mod editor;
pub mod flow;
pub mod render;
pub mod text;

pub use editor::{
    EditorApp, EditorCanvasView, EditorKey, EditorResult, EditorWindowView, PositionsEditor,
    PositionsEditorFactory, UnavailablePositionsEditor,
};
pub use flow::{
    ApplyPhase, FieldBackup, FieldId, FlowState, FrontendCatalog, PackageProvenance,
    PackageSelection, Page, Page as WizardPage, WizardStep,
};
pub use render::{DEFAULT_THEME, Theme, Widgets};
pub use text::{SecretString, TextPainter, wrap_text};
