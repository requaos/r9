#![forbid(unsafe_code)]

//! Shared pure widgets, text painting and nine-step frontend state used by
//! both `inst::gui` and `inst::tui`.

pub mod editor;
pub mod flow;
pub mod render;
pub mod text;

pub use editor::{
    default_positions_factory, EditorApp, EditorCanvasView, EditorKey, EditorResult,
    EditorWindowView, LayoutPositionsEditor, PositionsEditor, PositionsEditorFactory,
};
pub use flow::{
    ApplyPhase, ConnectivityStatus, FieldBackup, FieldId, FlowState, FrontendCatalog,
    PackageProvenance, Page, Page as WizardPage, StubNetworkIntegration, WifiScanEntry,
    WifiSecurity, WizardStep,
};
pub use render::{DEFAULT_THEME, Theme, Widgets};
pub use text::{SecretString, SecretUiExt, TextPainter, wrap_text};
