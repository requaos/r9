#![forbid(unsafe_code)]

//! `r9-gpui` graphical installer frontend.
//!
//! Every page is a pure projection of [`FlowState`] and [`WizardCore`].
//! Text is painted with real glyph sprites through [`TextPainter`] and
//! [`GlyphAtlas`]; widgets, hit-testing, keyboard focus and pointer
//! translation live in the shared `widget` module so the `/dev/cons` TUI and
//! host tests drive the same state machine.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use r9_draw::Rectangle;
use r9_gpui::event::{EventLoop, PlatformEvent, ScrollDelta};
use r9_gpui::scene::Scene;
use r9_gpui::theme::Theme as SharedTheme;
use r9_gpui::{
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PresentedFrame,
    PresenterError, WindowOptions,
};

use crate::model::NetworkIntegration;
use crate::preview;
use crate::widget::editor::{
    default_positions_factory, EditorCanvasView, EditorKey, PositionsEditor, PositionsEditorFactory,
};
use crate::widget::flow::{
    ApplyPhase, CascadeOutcome, FieldId, FlowState, Page, StubNetworkIntegration, WifiScanEntry,
    welcome_lines,
};
use crate::widget::render::{Theme, Widgets};
use crate::widget::text::{TextPainter, wrap_text};
use crate::wizard::{
    SasFingerprint, TopologyChoice, WizardCore, WizardStep, compute_sas_fingerprint,
};

/// The fallback message `run_with` prints when no display exists.
pub const GUI_UNAVAILABLE: &str =
    "r9-gpui: #G and /dev/draw are absent; falling back to the /dev/cons TUI";

const SIDEBAR_W: i32 = 230;
const HEADER_H: i32 = 52;
const FOOTER_H: i32 = 44;
const CONTENT_PAD: i32 = 14;
const LIST_HEADER_H: i32 = 18;
const LIST_ROW_H: i32 = 20;

/// Whether this namespace can open a graphical window: a draw surface
/// and a window system serving `/dev/wsys`.  The gen-0000 installer
/// session has `#i` bound at `/dev/draw` but no rio, so `/dev/wsys` is
/// the discriminator; without it the wizard falls back to the TUI.
pub fn display_available() -> bool {
    display_available_in(Path::new("/dev"))
}

/// [`display_available`] against a device directory (host tests use a
/// temporary root).
pub fn display_available_in(dev: &Path) -> bool {
    let draw = dev.join("draw");
    let has_draw = dev.join("gpu/clone").exists() || draw.join("new").exists() || draw.exists();
    has_draw && dev.join("wsys").exists()
}

/// What the graphical wizard decided.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum GuiOutcome {
    /// The operator committed the configuration.
    Committed,
    /// The operator quit without committing.
    Quit,
}

/// What one key or pointer action did.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum GuiAction {
    /// The scene changed.
    Changed,
    /// Nothing changed.
    None,
    /// Commit the staged configuration.
    Commit,
    /// Leave the wizard.
    Quit,
}

/// A focusable control on the current page or footer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Field(FieldId),
    Checkbox(CheckboxId),
    Choice(ChoiceId),
    Button(ButtonId),
    List(ListId),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CheckboxId {
    NicDhcp4,
    NicIpv6,
    NicStatic,
    EphemeralDiskless,
    DestructiveAck,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ChoiceId {
    Topology,
    EnrollmentMethod,
    UnlockPolicy,
    WifiSecurity,
    PackageSource,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ButtonId {
    Back,
    Next,
    Quit,
    WifiScan,
    CheckConnectivity,
    Positions,
    ResetDesktop,
    Apply,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ListId {
    Nics,
    Wifi,
    Services,
    Packages,
    AutoStart,
    Desktop,
    Rio,
    StorageDisks,
}

/// A hit-tested region in the graphical view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HitTarget {
    Step(usize),
    Control(Control),
    ListRow(ListId, usize),
    DialogContinue,
    DialogCancel,
    EditorSave,
    EditorCancel,
    EditorCanvas,
    ScrollbarTrack,
    ScrollbarThumb,
    ListScrollbarTrack(ListId),
    ListScrollbarThumb(ListId),
}

/// The explicit authorization produced by the confirmation page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitAuthorization {
    pub factory_reset: bool,
    pub destructive: bool,
    pub reentry: bool,
    pub checkbox: bool,
    pub phrase: Option<String>,
}

struct LayoutControl {
    control: Control,
    rect: Rectangle,
}

struct ListLayout {
    id: ListId,
    rect: Rectangle,
    rows: Vec<(usize, Rectangle)>,
    scrollbar: Option<ScrollbarLayout>,
    max_scroll: usize,
}

struct DialogLayout {
    panel: Rectangle,
    continue_rect: Rectangle,
    cancel_rect: Rectangle,
}

struct EditorLayout {
    panel: Rectangle,
    canvas: Rectangle,
    save_rect: Rectangle,
    cancel_rect: Rectangle,
}

#[derive(Copy, Clone)]
struct ScrollbarLayout {
    track: Rectangle,
    thumb: Rectangle,
}

struct GuiLayout {
    header: Rectangle,
    sidebar: Rectangle,
    content: Rectangle,
    footer: Rectangle,
    status_rect: Option<Rectangle>,
    steps: Vec<Rectangle>,
    controls: Vec<LayoutControl>,
    page_control_count: usize,
    lists: Vec<ListLayout>,
    preview_panel: Option<Rectangle>,
    dialog: Option<DialogLayout>,
    editor: Option<EditorLayout>,
    scrollbar: Option<ScrollbarLayout>,
    max_scroll: i32,
}

impl GuiLayout {
    fn control_rect(&self, control: &Control) -> Option<Rectangle> {
        self.controls.iter().find(|entry| &entry.control == control).map(|entry| entry.rect)
    }
}

/// The testable graphical view over a `WizardCore`.
pub struct InstGui<'a> {
    core: &'a mut WizardCore,
    state: FlowState,
    step_index: usize,
    focus: usize,
    cursor: usize,
    field_cursor: usize,
    desktop_cursor: usize,
    page_scroll: i32,
    preview_scroll: usize,
    width: i32,
    height: i32,
    sas: SasFingerprint,
    preview: Vec<String>,
    hardware_preview: Vec<String>,
    status: Option<String>,
    dialog_continue_focus: bool,
    editor: RefCell<Option<Box<dyn PositionsEditor>>>,
    positions_factory: Option<PositionsEditorFactory>,
    network_integration: RefCell<Box<dyn NetworkIntegration>>,
    painter: TextPainter,
    authorization: Option<CommitAuthorization>,
    apply_phase: ApplyPhase,
    editor_drag: bool,
    scroll_drag: bool,
    scroll_drag_grab: i32,
    list_scroll: BTreeMap<ListId, usize>,
    list_scroll_drag: Option<(ListId, i32)>,
    preview_path: Option<PathBuf>,
    preview_source: PathBuf,
    preview_reload: bool,
    /// The row and value before the first click of a possible double-click.
    desktop_click_origin: Option<(usize, String)>,
}

impl<'a> InstGui<'a> {
    /// Build the view over `core`.
    pub fn new(core: &'a mut WizardCore, width: i32, height: i32) -> Self {
        let reentry = core.is_reentry();
        Self::with_reentry(core, width, height, reentry)
    }

    /// Build the view with an explicit re-entry flag (typed ERASE required).
    pub fn with_reentry(core: &'a mut WizardCore, width: i32, height: i32, reentry: bool) -> Self {
        if reentry && !core.is_reentry() {
            core.mark_reentry();
        } else if !reentry && core.is_reentry() {
            core.reentry = false;
            core.set_reset_acknowledged(false);
            core.set_reset_phrase("");
            core.regenerate_or_patch_nix();
        }
        let state = FlowState::new(core);
        let page = Page::from_core_step(core.step);
        let mut view = Self {
            core,
            state,
            step_index: page.index(),
            focus: 0,
            cursor: 0,
            field_cursor: 0,
            desktop_cursor: 0,
            page_scroll: 0,
            preview_scroll: 0,
            width: width.max(640),
            height: height.max(480),
            sas: SasFingerprint { hex_code: String::new(), word_code: String::new() },
            preview: Vec::new(),
            hardware_preview: Vec::new(),
            status: None,
            dialog_continue_focus: true,
            editor: RefCell::new(None),
            positions_factory: None,
            network_integration: RefCell::new(Box::new(StubNetworkIntegration::default())),
            painter: TextPainter::new(),
            authorization: None,
            apply_phase: ApplyPhase::Idle,
            editor_drag: false,
            scroll_drag: false,
            scroll_drag_grab: 0,
            list_scroll: BTreeMap::new(),
            list_scroll_drag: None,
            preview_path: None,
            preview_source: PathBuf::from(preview::DEFAULT_SOURCE_PATH),
            preview_reload: false,
            desktop_click_origin: None,
        };
        view.refresh_view();
        view.ensure_focus_visible();
        view
    }

    pub fn set_reentry(&mut self, reentry: bool) {
        if reentry && !self.core.is_reentry() {
            self.core.mark_reentry();
        } else if !reentry {
            self.core.reentry = false;
            self.core.set_reset_acknowledged(false);
            self.core.set_reset_phrase("");
            self.core.regenerate_or_patch_nix();
        }
        self.state.password = Default::default();
        self.state.password_confirm = Default::default();
        self.state.refresh_from_core(self.core);
        self.refresh_view();
    }

    pub fn set_network_integration(&mut self, integration: Box<dyn NetworkIntegration>) {
        *self.network_integration.borrow_mut() = integration;
    }

    pub fn set_positions_factory(&mut self, factory: PositionsEditorFactory) {
        self.positions_factory = Some(factory);
    }

    pub fn set_wifi_networks(&mut self, networks: Vec<WifiScanEntry>) {
        if let Some(interface) = self.state.wireless_nic_name() {
            let _ = self.core.set_wifi_scan_results(&interface, networks);
            self.state.wifi_scan_status =
                format!("{} network(s) found", self.state.wifi_networks.len());
            self.state.refresh_from_core(self.core);
        }
    }

    /// Rebuild the projection from the authoritative core (also a test/host seam).
    pub fn sync_state(&mut self) {
        self.state.refresh_from_core(self.core);
        self.refresh_view();
    }

    /// Point the best-effort preview writer at `path`, preserving launch
    /// metadata from `source` (production uses `/tmp/r9-inst-preview.cfg` and
    /// the gen-0000 config; host tests use temporary files).
    pub fn configure_preview(&mut self, path: impl Into<PathBuf>, source: impl Into<PathBuf>) {
        self.preview_path = Some(path.into());
        self.preview_source = source.into();
    }

    /// The configured preview path, if any.
    pub fn preview_path(&self) -> Option<&Path> {
        self.preview_path.as_deref()
    }

    /// Write the live preview config from `WizardCore`'s desktop settings,
    /// preserving launch metadata.  Best-effort: false when not configured or
    /// the write failed.
    pub fn write_preview(&mut self) -> bool {
        let Some(path) = self.preview_path.clone() else { return false };
        let source = self.preview_source.clone();
        match preview::write_preview_config(&path, &source, &self.core.desktop.settings) {
            Ok(()) => {
                self.preview_reload = true;
                true
            }
            Err(error) => {
                self.status = Some(format!("live preview unavailable: {error}"));
                false
            }
        }
    }

    /// Restore the preview from the original gen-0000 config (Quit/Reset).
    pub fn restore_preview(&mut self) -> bool {
        let Some(path) = self.preview_path.clone() else { return false };
        let source = self.preview_source.clone();
        match preview::restore_preview_config(&path, &source) {
            Ok(()) => {
                self.preview_reload = true;
                true
            }
            Err(error) => {
                self.status = Some(format!("live preview unavailable: {error}"));
                false
            }
        }
    }

    /// Take the pending `wctl reload` request produced by a preview write or
    /// restore.  The GUI event loop calls `window.reload_config()`.
    pub fn take_preview_reload(&mut self) -> bool {
        std::mem::take(&mut self.preview_reload)
    }

    /// Resolve the current desktop settings into the shared theme, refresh
    /// the painter font when its spec changed, and project installer roles,
    /// geometry and effects.  Interior mutability keeps `build_scene(&self)`
    /// usable while allowing live font changes on the next frame.
    fn sync_theme(&self) -> Theme {
        let shared = SharedTheme::from_desktop(&self.core.desktop.settings);
        self.painter.ensure_font(&shared);
        Theme::from_shared(&shared)
    }

    /// The active installer theme projection (test/inspection seam).
    pub fn theme(&self) -> Theme {
        self.sync_theme()
    }

    /// The active glyph generation, bumped whenever the font spec changes.
    pub fn painter_font_generation(&self) -> u32 {
        self.painter.font_generation()
    }

    /// The active painter's compact cell size `(width, height)`.
    pub fn painter_cell_size(&self) -> (i32, i32) {
        (self.cell_w(), self.cell_h())
    }

    /// The active painter's cell size at a widget `scale`.
    pub fn painter_cell_size_at(&self, scale: i32) -> (i32, i32) {
        (self.painter.cell_width(scale).max(1), self.painter.cell_height(scale).max(1))
    }

    /// The active painter's row pitch including line spacing.
    pub fn painter_line_height(&self) -> i32 {
        self.line_h()
    }

    /// Width of `text` at compact scale using the active painter.
    pub fn painter_text_width(&self, text: &str) -> i32 {
        self.painter.text_width(text, 1)
    }

    fn cell_w(&self) -> i32 {
        self.painter.cell_width(1).max(1)
    }

    fn cell_h(&self) -> i32 {
        self.painter.cell_height(1).max(1)
    }

    fn line_h(&self) -> i32 {
        self.painter.line_height(1).max(1)
    }

    fn row_h(&self) -> i32 {
        (self.painter.cell_height(1) + 6).max(LIST_ROW_H)
    }

    fn list_header_h(&self) -> i32 {
        (self.painter.cell_height(1) + 4).max(LIST_HEADER_H)
    }

    fn header_h(&self) -> i32 {
        let title = self.painter.cell_height(2);
        (4 + title + 2 + self.painter.cell_height(1) + 4).max(HEADER_H)
    }

    fn footer_h(&self) -> i32 {
        (self.painter.cell_height(1) + 20).max(FOOTER_H)
    }

    fn sidebar_w(&self) -> i32 {
        let widest = self
            .painter
            .text_width("9. AutoStart", 1)
            .max(self.painter.text_width("user + NIC/Wi-Fi", 1));
        SIDEBAR_W.max(widest + 48)
    }

    fn step_h(&self) -> i32 {
        (self.painter.cell_height(1) * 2 + 14).max(42)
    }

    fn preview_after_settings_change(
        &mut self,
        before: r9_nixcfg::r9_desktop_config::DesktopSettings,
    ) {
        if self.core.desktop.settings != before {
            let _ = self.write_preview();
        }
    }

    /// Refit the wizard to a resized rio window (same minimums as `new`).
    pub fn resize(&mut self, width: i32, height: i32) {
        self.width = width.max(640);
        self.height = height.max(480);
        self.refresh_view();
        self.ensure_focus_visible();
    }

    /// Edit a field through the shared frontend projection (host/test seam).
    pub fn set_field(&mut self, field: FieldId, value: &str) {
        self.state.set_field_any(self.core, field, value);
        self.refresh_view();
    }

    /// Test/host seam: move the active list cursor.
    pub fn set_cursor(&mut self, row: usize) {
        let list = self.focused_control().and_then(|control| match control {
            Control::List(list) => Some(list),
            _ => None,
        });
        if let Some(list) = list {
            let count = self.list_row_count(list);
            self.cursor = row.min(count.saturating_sub(1));
            self.ensure_list_cursor_visible(list);
            self.ensure_focus_visible();
        }
    }

    /// Test/host seam: focus a control by identity.
    pub fn focus_control(&mut self, control: &Control) -> bool {
        if let Some(index) = self.controls_index(control) {
            self.focus = index;
            if let Control::Field(field) = control {
                self.field_cursor = self.state.field_char_len(*field);
            }
            if let Control::List(list) = control {
                self.cursor = self.cursor.min(self.list_row_count(*list).saturating_sub(1));
                self.ensure_list_cursor_visible(*list);
            }
            self.ensure_focus_visible();
            true
        } else {
            false
        }
    }

    /// Test/host seam: current rectangle for a hit target.
    pub fn hit_rect(&self, target: &HitTarget) -> Option<Rectangle> {
        let layout = self.compute_layout();
        match target {
            HitTarget::Step(index) => layout.steps.get(*index).copied(),
            HitTarget::Control(control) => layout.control_rect(control),
            HitTarget::ListRow(list_id, row) => {
                layout.lists.iter().find(|list| list.id == *list_id).and_then(|list| {
                    list.rows.iter().find(|(candidate, _)| candidate == row).map(|(_, rect)| *rect)
                })
            }
            HitTarget::DialogContinue => layout.dialog.as_ref().map(|dialog| dialog.continue_rect),
            HitTarget::DialogCancel => layout.dialog.as_ref().map(|dialog| dialog.cancel_rect),
            HitTarget::EditorSave => layout.editor.as_ref().map(|editor| editor.save_rect),
            HitTarget::EditorCancel => layout.editor.as_ref().map(|editor| editor.cancel_rect),
            HitTarget::EditorCanvas => layout.editor.as_ref().map(|editor| editor.canvas),
            HitTarget::ScrollbarTrack => layout.scrollbar.as_ref().map(|bar| bar.track),
            HitTarget::ScrollbarThumb => layout.scrollbar.as_ref().map(|bar| bar.thumb),
            HitTarget::ListScrollbarTrack(list) => layout
                .lists
                .iter()
                .find(|entry| entry.id == *list)
                .and_then(|entry| entry.scrollbar.as_ref())
                .map(|bar| bar.track),
            HitTarget::ListScrollbarThumb(list) => layout
                .lists
                .iter()
                .find(|entry| entry.id == *list)
                .and_then(|entry| entry.scrollbar.as_ref())
                .map(|bar| bar.thumb),
        }
    }

    pub fn state(&self) -> &FlowState {
        &self.state
    }

    pub fn core(&self) -> &WizardCore {
        self.core
    }

    pub fn core_mut(&mut self) -> &mut WizardCore {
        self.core
    }

    pub fn state_mut(&mut self) -> &mut FlowState {
        &mut self.state
    }

    fn refresh_view(&mut self) {
        self.sas = self.state.sas(self.core);
        self.preview = self.core.config_nix_buf.lines().map(str::to_owned).collect();
        self.hardware_preview = self.core.hardware_nix_buf.lines().map(str::to_owned).collect();
        if let Some(control) = self.focused_control()
            && let Control::Field(field) = control
        {
            self.field_cursor = self.field_cursor.min(self.state.field_char_len(field));
        }
    }

    /// The eight-hex SAS badge text.
    pub fn sas_badge_text(&self) -> &str {
        &self.sas.hex_code
    }

    /// The four-word SAS phrase.
    pub fn sas_word_text(&self) -> &str {
        &self.sas.word_code
    }

    /// The current `.nix` preview lines (full configuration.nix).
    pub fn nix_preview(&self) -> &[String] {
        &self.preview
    }

    /// The current `hardware.nix` preview lines.
    pub fn hardware_preview(&self) -> &[String] {
        &self.hardware_preview
    }

    /// The active flow page (nine steps).
    pub fn page(&self) -> Page {
        Page::ALL[self.step_index.min(Page::ALL.len() - 1)]
    }

    /// The compatibility six-step view of the active page.
    pub fn step(&self) -> WizardStep {
        self.page().to_core_step()
    }

    /// The selected list row.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The last status or validation error.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// The explicit authorization produced when the confirmation succeeds.
    pub fn commit_authorization(&self) -> Option<&CommitAuthorization> {
        self.authorization.as_ref()
    }

    pub fn apply_phase(&self) -> &ApplyPhase {
        &self.apply_phase
    }

    pub fn set_apply_phase(&mut self, phase: ApplyPhase) {
        self.apply_phase = phase;
    }

    pub fn set_status(&mut self, status: impl Into<String>) {
        self.status = Some(status.into());
    }

    /// Report a staging/apply error so the confirmation page paints it.
    pub fn report_apply_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.apply_phase = ApplyPhase::Failed(message.clone());
        self.status = Some(message);
    }

    /// All visible text painted by the most recent `build_scene`.
    pub fn painted_text(&self) -> String {
        self.painter.visible_text()
    }

    /// Number of glyph tiles queued in the atlas by the last scene build.
    pub fn painter_atlas_tiles(&self) -> usize {
        self.painter.atlas_pending()
    }

    /// Host-test seam: validate and stage the generated files after the
    /// explicit confirmation already produced `GuiAction::Commit`.
    pub fn stage_validated_config(&mut self) -> Result<String, String> {
        self.apply_phase = ApplyPhase::Staging;
        match self.core.validate_and_stage() {
            Ok(staged) => {
                self.apply_phase = ApplyPhase::Ready;
                self.status = Some(format!(
                    "staged configuration.nix and hardware.nix ({}…)",
                    &staged.digest[..16.min(staged.digest.len())]
                ));
                self.state.refresh_from_core(self.core);
                self.refresh_view();
                Ok(staged.digest)
            }
            Err(error) => {
                self.report_apply_error(error.clone());
                Err(error)
            }
        }
    }

    pub fn editor_active(&self) -> bool {
        self.editor.borrow().is_some()
    }

    pub fn pending_dialog_message(&self) -> Option<&str> {
        self.state.dialog.as_ref().map(|dialog| dialog.message.as_str())
    }

    pub fn dialog_focus_continue(&self) -> bool {
        self.dialog_continue_focus
    }

    pub fn focused_control(&self) -> Option<Control> {
        let controls = self.all_controls();
        controls.get(self.focus).cloned()
    }

    fn all_controls(&self) -> Vec<Control> {
        let mut controls = self.page_controls();
        controls.extend(self.footer_controls());
        controls
    }

    fn footer_controls(&self) -> Vec<Control> {
        let page = self.page();
        let mut controls = Vec::new();
        if page.index() > 0 {
            controls.push(Control::Button(ButtonId::Back));
        }
        if page != Page::Commit {
            controls.push(Control::Button(ButtonId::Next));
        }
        controls.push(Control::Button(ButtonId::Quit));
        controls
    }

    fn page_controls(&self) -> Vec<Control> {
        match self.page() {
            Page::Welcome => Vec::new(),
            Page::Identity => {
                let mut controls = vec![
                    Control::Field(FieldId::Sysname),
                    Control::Field(FieldId::Domain),
                    Control::Choice(ChoiceId::Topology),
                ];
                if self.state.topology == TopologyChoice::JoinExistingDomain {
                    controls.push(Control::Field(FieldId::Endpoint));
                    controls.push(Control::Choice(ChoiceId::EnrollmentMethod));
                    if self.state.join_method == r9_nixcfg::schema::EnrollmentMethod::OfflineBundle
                    {
                        controls.push(Control::Field(FieldId::BundlePath));
                    }
                }
                controls.push(Control::Choice(ChoiceId::UnlockPolicy));
                controls
            }
            Page::UserNetwork => vec![
                Control::Field(FieldId::Username),
                Control::Field(FieldId::Password),
                Control::Field(FieldId::PasswordConfirm),
                Control::Field(FieldId::Uid),
                Control::List(ListId::Nics),
                Control::Checkbox(CheckboxId::NicDhcp4),
                Control::Checkbox(CheckboxId::NicIpv6),
                Control::Checkbox(CheckboxId::NicStatic),
                Control::Field(FieldId::StaticAddress),
                Control::Field(FieldId::StaticGateway),
                Control::Field(FieldId::StaticDns),
                Control::List(ListId::Wifi),
                Control::Button(ButtonId::WifiScan),
                Control::Field(FieldId::WifiSsid),
                Control::Choice(ChoiceId::WifiSecurity),
                Control::Field(FieldId::WifiPassword),
                Control::Button(ButtonId::CheckConnectivity),
            ],
            Page::Desktop => {
                vec![Control::List(ListId::Desktop), Control::List(ListId::Rio)]
            }
            Page::Services => vec![Control::List(ListId::Services)],
            Page::Packages => {
                let mut controls = vec![Control::Choice(ChoiceId::PackageSource)];
                if self.state.package_source_is_remote() {
                    controls.push(Control::Field(FieldId::RemoteIndex));
                    controls.push(Control::Field(FieldId::RemoteIndexPath));
                    controls.push(Control::Field(FieldId::RemotePubkey));
                }
                controls.push(Control::List(ListId::Packages));
                controls
            }
            Page::AutoStart => {
                vec![Control::List(ListId::AutoStart), Control::Button(ButtonId::Positions)]
            }
            Page::Review => {
                let mut controls = Vec::new();
                if !self.core.hw.disks.is_empty() {
                    controls.push(Control::List(ListId::StorageDisks));
                }
                controls.push(Control::Checkbox(CheckboxId::EphemeralDiskless));
                controls.push(Control::Button(ButtonId::ResetDesktop));
                controls
            }
            Page::Commit => {
                let mut controls = vec![Control::Checkbox(CheckboxId::DestructiveAck)];
                if self.state.reentry {
                    controls.push(Control::Field(FieldId::ErasePhrase));
                }
                controls.push(Control::Button(ButtonId::Apply));
                controls
            }
        }
    }

    fn control_height(&self, control: &Control) -> i32 {
        match control {
            Control::Field(_) => (self.cell_h() + 16).max(30),
            Control::Checkbox(_) => (self.cell_h() + 10).max(24),
            Control::Choice(_) => (self.cell_h() + 14).max(28),
            Control::Button(_) => (self.cell_h() + 16).max(30),
            Control::List(list) => {
                let count = self.list_row_count(*list);
                let visible = count.min(self.max_rows_for_list(*list)).max(1);
                let gap = self.sync_theme().item_gap;
                self.list_header_h()
                    + visible as i32 * self.row_h()
                    + (visible.saturating_sub(1) as i32) * gap
                    + 6
            }
        }
    }

    fn max_rows_for_list(&self, list: ListId) -> usize {
        match list {
            ListId::Nics => 4,
            ListId::Wifi => 4,
            ListId::Desktop => {
                // The Desktop page stacks the schema list above the fixed-height
                // Rio behavior list and its changed-leaves strip; expand the
                // schema list into the rest of the content viewport.
                let theme = self.sync_theme();
                let content_h = (self.height - self.header_h() - self.footer_h() - 18).max(0);
                let fixed: i32 = self
                    .page_controls()
                    .into_iter()
                    .filter(|control| !matches!(control, Control::List(_)))
                    .map(|control| self.control_height(&control) + 4)
                    .sum();
                let rio_rows = 4i32;
                let rio_h = self.list_header_h()
                    + rio_rows * self.row_h()
                    + (rio_rows.saturating_sub(1)) * theme.item_gap
                    + 6;
                let strip_h = (self.cell_h() + 4).max(18);
                let avail =
                    content_h - fixed - (rio_h + 4) - self.list_header_h() - 6 - strip_h - 4;
                let pitch = (self.row_h() + theme.item_gap).max(1);
                ((avail / pitch).max(1) as usize).min(64)
            }
            ListId::Rio => 4,
            ListId::StorageDisks => 3,
            ListId::Services | ListId::Packages => {
                let theme = self.sync_theme();
                let content_h = (self.height - self.header_h() - self.footer_h() - 18).max(0);
                let fixed: i32 = self
                    .page_controls()
                    .into_iter()
                    .filter(|control| !matches!(control, Control::List(_)))
                    .map(|control| self.control_height(&control) + 4)
                    .sum();
                let avail = content_h - fixed - self.list_header_h() - 6 - 8;
                let pitch = (self.row_h() + theme.item_gap).max(1);
                ((avail / pitch).max(1) as usize).min(64)
            }
            _ => 8,
        }
    }

    fn list_row_count(&self, list: ListId) -> usize {
        match list {
            ListId::Nics => self.state.nics.len(),
            ListId::Wifi => self.state.wifi_networks.len(),
            ListId::Services => self.state.service_rows().len(),
            ListId::Packages => self.state.package_rows().len(),
            ListId::AutoStart => self.state.catalog.autostart_apps().len(),
            ListId::Desktop => self.state.desktop_controls().len(),
            ListId::Rio => 4,
            ListId::StorageDisks => self.core.hw.disks.len(),
        }
    }

    fn list_window(&self, list: ListId, count: usize) -> (usize, usize) {
        let max_rows = self.max_rows_for_list(list);
        let visible = count.min(max_rows);
        if visible == 0 {
            return (0, 0);
        }
        let max_start = count.saturating_sub(visible);
        let start = self.list_scroll.get(&list).copied().unwrap_or(0).min(max_start);
        (start, (start + visible).min(count))
    }

    fn ensure_list_cursor_visible(&mut self, list: ListId) {
        let count = self.list_row_count(list);
        let visible = count.min(self.max_rows_for_list(list));
        if visible == 0 {
            return;
        }
        let max_start = count.saturating_sub(visible);
        let mut start = self.list_scroll.get(&list).copied().unwrap_or(0).min(max_start);
        if self.focused_control() == Some(Control::List(list)) {
            let cursor = self.cursor.min(count.saturating_sub(1));
            if cursor < start {
                start = cursor;
            } else if cursor >= start + visible {
                start = cursor + 1 - visible;
            }
        }
        self.list_scroll.insert(list, start.min(max_start));
    }

    fn button_label(&self, button: ButtonId, _control: &Control) -> String {
        let page = self.page();
        match button {
            ButtonId::Back => "Back".to_owned(),
            ButtonId::Next => match page {
                Page::Welcome => "Begin setup".to_owned(),
                Page::Review => "Continue to apply".to_owned(),
                _ => "Next".to_owned(),
            },
            ButtonId::Quit => "Quit".to_owned(),
            ButtonId::WifiScan => "Scan Wi-Fi".to_owned(),
            ButtonId::CheckConnectivity => "Check connectivity".to_owned(),
            ButtonId::Positions => "Positions…".to_owned(),
            ButtonId::ResetDesktop => "Reset desktop to defaults".to_owned(),
            ButtonId::Apply => {
                if self.state.reentry {
                    "Apply factory reset (erase)".to_owned()
                } else {
                    "Apply factory reset".to_owned()
                }
            }
        }
    }

    fn checkbox_label(&self, checkbox: CheckboxId) -> String {
        match checkbox {
            CheckboxId::NicDhcp4 => format!(
                "DHCPv4 enabled on {}",
                self.state
                    .active_nic()
                    .map(|nic| nic.name.as_str())
                    .unwrap_or("(no NIC)")
            ),
            CheckboxId::NicIpv6 => format!(
                "IPv6 SLAAC/RA enabled on {}",
                self.state
                    .active_nic()
                    .map(|nic| nic.name.as_str())
                    .unwrap_or("(no NIC)")
            ),
            CheckboxId::NicStatic => format!(
                "Use static IPv4 on {} (currently {})",
                self.state
                    .active_nic()
                    .map(|nic| nic.name.as_str())
                    .unwrap_or("(no NIC)"),
                if self.state.active_nic().is_some_and(|nic| nic.static_mode) {
                    "static"
                } else {
                    "dhcpv4"
                }
            ),
            CheckboxId::EphemeralDiskless => {
                format!(
                    "ram-ephemeral diskless mode ({})",
                    if self.core.ephemeral_diskless { "enabled" } else { "disabled" }
                )
            }
            CheckboxId::DestructiveAck => {
                "I understand this is a factory reset: prior users, credentials, configurations and data will be erased"
                    .to_owned()
            }
        }
    }

    fn choice_label(&self, choice: ChoiceId) -> (String, String) {
        match choice {
            ChoiceId::Topology => (
                "domain topology".to_owned(),
                format!(
                    "{} — {}",
                    FlowState::topology_label(self.state.topology),
                    self.state.topology.as_str()
                ),
            ),
            ChoiceId::EnrollmentMethod => {
                ("enrollment method".to_owned(), self.state.join_method.as_str().to_owned())
            }
            ChoiceId::UnlockPolicy => {
                ("unlock policy".to_owned(), self.state.unlock_policy.as_str().to_owned())
            }
            ChoiceId::WifiSecurity => {
                ("Wi-Fi security".to_owned(), self.state.wifi_security.as_str().to_owned())
            }
            ChoiceId::PackageSource => (
                "package source".to_owned(),
                self.state.package_source_label().to_owned(),
            ),
        }
    }

    fn list_title(&self, list: ListId) -> &'static str {
        match list {
            ListId::Nics => "network interfaces (wired/wireless; link/address status)",
            ListId::Wifi => "Wi-Fi networks (Scan, then select SSID)",
            ListId::Services => {
                "service catalog (Space/Enter toggles; descriptions + architecture)"
            }
            ListId::Packages => "r9pkgs packages & source trees (provenance + required-by)",
            ListId::AutoStart => "auto-start programs (selecting adds required package)",
            ListId::Desktop => {
                "services.desktop schema controls (click/right-click/double-click; Space)"
            }
            ListId::Rio => "rio desktop behavior",
            ListId::StorageDisks => "target storage & partitions",
        }
    }

    fn list_row_parts(&self, list: ListId, row: usize) -> (String, String, Option<bool>) {
        match list {
            ListId::Nics => {
                let Some(nic) = self.state.nics.get(row) else {
                    return (String::new(), String::new(), None);
                };
                let kind = if nic.wireless { "wireless" } else { "wired" };
                let link = if nic.link_up { "link up" } else { "no link" };
                let mode = if nic.static_mode { "static" } else { "dhcpv4" };
                let ipv6 = if nic.ipv6_slaac { "ipv6 slaac/ra" } else { "ipv6 off" };
                (
                    format!("{} [{}] {} {}", nic.name, kind, link, nic.mac),
                    format!("{} / {} / {}", mode, ipv6, nic.address),
                    None,
                )
            }
            ListId::Wifi => {
                let Some(net) = self.state.wifi_networks.get(row) else {
                    return (
                        "(no networks found; press Scan Wi-Fi)".to_owned(),
                        String::new(),
                        None,
                    );
                };
                (
                    format!(
                        "{}  [{}]  signal {} dBm  ch {}",
                        net.ssid,
                        net.security.as_str(),
                        net.signal_dbm,
                        net.channel
                    ),
                    String::new(),
                    None,
                )
            }
            ListId::Services => {
                let rows = self.state.service_rows();
                let Some(service) = rows.get(row) else {
                    return (String::new(), String::new(), None);
                };
                (
                    format!(
                        "{} ({})  [{}]  arch {}{}",
                        service.name,
                        service.id,
                        if service.selected {
                            if service.supported { "selected" } else { "unsupported" }
                        } else {
                            "off"
                        },
                        service.arches,
                        if service.hardware.is_empty() {
                            String::new()
                        } else {
                            format!("  hw {}", service.hardware)
                        }
                    ),
                    format!("{} — requires {}", service.description, service.required_summary),
                    Some(service.selected),
                )
            }
            ListId::Packages => {
                let rows = self.state.package_rows();
                let Some(package) = rows.get(row) else {
                    return (String::new(), String::new(), None);
                };
                let provenance =
                    package.provenance.map(|provenance| provenance.label()).unwrap_or("unselected");
                let required = if package.required_by.is_empty() {
                    "-".to_owned()
                } else {
                    package.required_by.join(", ")
                };
                (
                    format!("{}  [{}]  required by: {}", package.id, provenance, required),
                    format!(
                        "{}{}",
                        if package.source_tree { "source tree — " } else { "" },
                        package.description
                    ),
                    Some(package.selected),
                )
            }
            ListId::AutoStart => {
                let apps = self.state.catalog.autostart_apps();
                let Some(app) = apps.get(row) else {
                    return (String::new(), String::new(), None);
                };
                (
                    format!(
                        "{} ({})  [{}]  command {}",
                        app.name,
                        app.id,
                        if self.state.autostart_selected.contains(&app.id) {
                            "auto-start"
                        } else {
                            "off"
                        },
                        app.command
                    ),
                    format!("{} — requires package {}", app.description, app.package),
                    Some(self.state.autostart_selected.contains(&app.id)),
                )
            }
            ListId::Desktop => {
                let controls = self.state.desktop_controls();
                let Some(control) = controls.get(row) else {
                    return (String::new(), String::new(), None);
                };
                let editing =
                    self.state.desktop_edit.as_ref().filter(|edit| edit.path == control.path);
                let value = editing
                    .map(|edit| format!("{}_", edit.text))
                    .unwrap_or_else(|| control.value.clone());
                (
                    format!(
                        "{} = {}{}",
                        control.label,
                        value,
                        if control.changed { "  [changed]" } else { "" }
                    ),
                    format!("services.desktop.{}", control.path),
                    None,
                )
            }
            ListId::Rio => {
                let rows = self.state.rio_controls();
                let Some(row) = rows.get(row) else {
                    return (String::new(), String::new(), None);
                };
                (
                    format!(
                        "{} = {}{}",
                        row.label,
                        row.value,
                        if row.changed { "  [changed]" } else { "" }
                    ),
                    format!("services.desktop.{}", row.id),
                    None,
                )
            }
            ListId::StorageDisks => {
                let Some(disk) = self.core.hw.disks.get(row) else {
                    return (String::new(), String::new(), None);
                };
                let selected =
                    self.core.selected_disk_idx == Some(row) && !self.core.ephemeral_diskless;
                (
                    format!(
                        "{} — {} ({} GiB){}",
                        disk.dev_dir,
                        disk.model,
                        disk.total_bytes / crate::wizard::GIB,
                        if selected { "  [selected]" } else { "" }
                    ),
                    format!("sector {}", disk.sector_size),
                    None,
                )
            }
        }
    }

    fn compute_layout(&self) -> GuiLayout {
        self.compute_layout_with_scroll(self.page_scroll)
    }

    fn compute_layout_with_scroll(&self, scroll: i32) -> GuiLayout {
        let theme = self.sync_theme();
        self.compute_layout_with_scroll_and_theme(scroll, &theme)
    }

    fn compute_layout_with_scroll_and_theme(&self, scroll: i32, theme: &Theme) -> GuiLayout {
        let header_h = self.header_h();
        let footer_h = self.footer_h();
        let sidebar_w = self.sidebar_w();
        let row_h = self.row_h();
        let list_header_h = self.list_header_h();
        let header = Rectangle::from_coords(0, 0, self.width, header_h);
        let sidebar =
            Rectangle::from_coords(0, header_h, sidebar_w, (self.height - footer_h).max(header_h));
        let footer = Rectangle::from_coords(
            0,
            (self.height - footer_h).max(header_h),
            self.width,
            self.height,
        );
        let content = Rectangle::from_coords(
            sidebar_w + CONTENT_PAD,
            header_h + 10,
            self.width - CONTENT_PAD,
            footer.min.y - 8,
        );
        let mut steps = Vec::new();
        let step_h = self.step_h();
        for index in 0..Page::ALL.len() {
            let y = header_h + 12 + index as i32 * step_h;
            steps.push(Rectangle::from_coords(10, y, sidebar_w - 10, y + step_h - 6));
        }
        let page = self.page();
        let page_controls = self.page_controls();
        let page_count = page_controls.len();
        let footer_controls = self.footer_controls();
        let mut controls = Vec::new();
        let mut lists = Vec::new();
        let mut preview_panel = None;
        let review = page == Page::Review;
        let column_right = content.max.x - 14;
        let column_dx = if review {
            ((column_right - content.min.x) * 42 / 100).max(280)
        } else {
            (column_right - content.min.x).max(1)
        };
        let commit_offset = 50 + 4 * (self.cell_h() + 4) + 10;
        let mut y = if page == Page::Commit {
            content.min.y + commit_offset - scroll
        } else {
            content.min.y - scroll
        };
        let row_pitch = row_h + theme.item_gap;
        let item_inset = theme.item_inset;
        for control in page_controls {
            let height = self.control_height(&control);
            let rect =
                Rectangle::from_coords(content.min.x, y, content.min.x + column_dx, y + height);
            if let Control::List(list) = &control {
                let count = self.list_row_count(*list);
                let (start, end) = self.list_window(*list, count);
                let visible = end.saturating_sub(start);
                let max_scroll = count.saturating_sub(visible);
                let scrollbar = if max_scroll > 0 && visible > 0 {
                    let track = Rectangle::from_coords(
                        rect.max.x - 10,
                        rect.min.y + list_header_h,
                        rect.max.x - 2,
                        rect.max.y - 3,
                    );
                    let view_h = visible.max(1) as i64;
                    let total_h = count.max(1) as i64;
                    let thumb_h = ((i64::from(track.dy()) * view_h) / total_h)
                        .clamp(24, i64::from(track.dy().max(1))) as i32;
                    let travel = (track.dy() - thumb_h).max(0);
                    let thumb_y = track.min.y
                        + ((i64::from(travel) * start.min(max_scroll) as i64)
                            / max_scroll.max(1) as i64) as i32;
                    Some(ScrollbarLayout {
                        track,
                        thumb: Rectangle::from_coords(
                            track.min.x,
                            thumb_y,
                            track.max.x,
                            thumb_y + thumb_h,
                        ),
                    })
                } else {
                    None
                };
                let row_right = if scrollbar.is_some() { rect.max.x - 14 } else { rect.max.x - 4 };
                let mut rows = Vec::new();
                let row_area_y = rect.min.y + list_header_h;
                for (slot, row) in (start..end).enumerate() {
                    let ry = row_area_y + slot as i32 * row_pitch;
                    rows.push((
                        row,
                        Rectangle::from_coords(
                            rect.min.x + 4 + item_inset,
                            ry,
                            row_right - item_inset,
                            ry + row_h - 2,
                        ),
                    ));
                }
                lists.push(ListLayout { id: *list, rect, rows, scrollbar, max_scroll });
            }
            controls.push(LayoutControl { control, rect });
            y += height + 4;
        }
        let max_bottom = controls[..page_count]
            .iter()
            .map(|entry| entry.rect.max.y + scroll)
            .max()
            .unwrap_or(content.max.y);
        let max_scroll = (max_bottom + 8 - content.max.y).max(0);
        let scrollbar = if max_scroll > 0 && content.dy() > 0 {
            let track = Rectangle::from_coords(
                content.max.x - 10,
                content.min.y,
                content.max.x - 2,
                content.max.y,
            );
            let view_h = i64::from(content.dy());
            let total_h = i64::from(content.dy() + max_scroll);
            let thumb_h = ((i64::from(track.dy()) * view_h) / total_h)
                .clamp(24, i64::from(track.dy())) as i32;
            let travel = (track.dy() - thumb_h).max(0);
            let clamped = scroll.clamp(0, max_scroll);
            let thumb_y = track.min.y
                + ((i64::from(travel) * i64::from(clamped)) / i64::from(max_scroll)) as i32;
            Some(ScrollbarLayout {
                track,
                thumb: Rectangle::from_coords(track.min.x, thumb_y, track.max.x, thumb_y + thumb_h),
            })
        } else {
            None
        };
        if review {
            let px = content.min.x + column_dx + 10;
            preview_panel =
                Some(Rectangle::from_coords(px, content.min.y, column_right, content.max.y));
        }
        // Footer buttons are right aligned; keep the same order as all_controls.
        let mut right = footer.max.x - 14;
        let mut footer_rects = Vec::new();
        for control in footer_controls.iter().rev() {
            let label = match control {
                Control::Button(button) => self.button_label(*button, control),
                _ => String::new(),
            };
            let natural = self.painter.text_width(&label, 1) + 24;
            let max_w = (220 * self.cell_w() / 8).clamp(220, 420);
            let width = natural.clamp(86, max_w);
            let rect =
                Rectangle::from_coords(right - width, footer.min.y + 8, right, footer.max.y - 8);
            footer_rects.push((control.clone(), rect));
            right -= width + 10;
        }
        footer_rects.reverse();
        for (control, rect) in footer_rects {
            controls.push(LayoutControl { control, rect });
        }
        let status_rect = if self.status.is_some()
            || (matches!(page, Page::Identity | Page::UserNetwork | Page::Commit)
                && self.state.first_field_error().is_some())
        {
            Some(Rectangle::from_coords(
                sidebar_w + CONTENT_PAD,
                footer.min.y + 4,
                (right - 6).max(sidebar_w + CONTENT_PAD + 60),
                footer.max.y - 4,
            ))
        } else {
            None
        };
        let dialog = if self.state.dialog.is_some() {
            let dialog_h = (self.cell_h() * 10 + 120).max(240);
            let panel = Rectangle::from_coords(
                (self.width - 640) / 2,
                (self.height - dialog_h) / 2,
                (self.width + 640) / 2,
                (self.height + dialog_h) / 2,
            );
            let button_h = (self.cell_h() + 16).max(30);
            Some(DialogLayout {
                panel,
                continue_rect: Rectangle::from_coords(
                    panel.min.x + 360,
                    panel.max.y - button_h - 16,
                    panel.min.x + 470,
                    panel.max.y - 16,
                ),
                cancel_rect: Rectangle::from_coords(
                    panel.min.x + 486,
                    panel.max.y - button_h - 16,
                    panel.min.x + 596,
                    panel.max.y - 16,
                ),
            })
        } else {
            None
        };
        let editor = if self.editor.borrow().is_some() {
            let panel = Rectangle::from_coords(36, 58, self.width - 36, self.height - 36);
            let canvas = Rectangle::from_coords(
                panel.min.x + 16,
                panel.min.y + 40,
                panel.min.x + (panel.dx() * 68 / 100),
                panel.max.y - 58,
            );
            let button_h = (self.cell_h() + 16).max(30);
            Some(EditorLayout {
                panel,
                canvas,
                save_rect: Rectangle::from_coords(
                    panel.max.x - 220,
                    panel.max.y - button_h - 16,
                    panel.max.x - 116,
                    panel.max.y - 16,
                ),
                cancel_rect: Rectangle::from_coords(
                    panel.max.x - 104,
                    panel.max.y - button_h - 16,
                    panel.max.x - 16,
                    panel.max.y - 16,
                ),
            })
        } else {
            None
        };
        GuiLayout {
            header,
            sidebar,
            content,
            footer,
            status_rect,
            steps,
            controls,
            page_control_count: page_count,
            lists,
            preview_panel,
            dialog,
            editor,
            scrollbar,
            max_scroll,
        }
    }

    fn ensure_focus_visible(&mut self) {
        if self.height <= 0 {
            return;
        }
        let layout = self.compute_layout_with_scroll(0);
        let Some(control) = self.focused_control() else { return };
        let Some(rect) = layout.control_rect(&control) else { return };
        let view_top = layout.content.min.y;
        let view_bottom = layout.content.max.y;
        let max_scroll = layout.max_scroll;
        if rect.min.y - self.page_scroll < view_top {
            self.page_scroll = (rect.min.y - view_top).max(0);
        } else if rect.max.y - self.page_scroll > view_bottom {
            self.page_scroll = rect.max.y - view_bottom;
        }
        self.page_scroll = self.page_scroll.clamp(0, max_scroll.max(0));
    }

    fn set_page_scroll(&mut self, scroll: i32) -> GuiAction {
        let max_scroll = self.compute_layout_with_scroll(0).max_scroll;
        let next = scroll.clamp(0, max_scroll.max(0));
        if next != self.page_scroll {
            self.page_scroll = next;
            GuiAction::Changed
        } else {
            GuiAction::None
        }
    }

    fn controls_index(&self, control: &Control) -> Option<usize> {
        self.all_controls().iter().position(|candidate| candidate == control)
    }

    fn navigate_to_page(&mut self, page: Page) -> GuiAction {
        let changed = page != self.page();
        self.step_index = page.index();
        self.focus = 0;
        self.cursor = 0;
        self.page_scroll = 0;
        self.field_cursor = 0;
        self.desktop_cursor = 0;
        self.list_scroll.clear();
        self.list_scroll_drag = None;
        self.desktop_click_origin = None;
        if page != Page::Welcome {
            self.core.step = page.to_core_step();
        }
        if page == Page::UserNetwork {
            self.core.refresh_nics_from_hardware();
        }
        if let Some(Control::Field(field)) = self.all_controls().first() {
            self.field_cursor = self.state.field_char_len(*field);
        }
        self.ensure_focus_visible();
        self.refresh_view();
        if changed { GuiAction::Changed } else { GuiAction::None }
    }

    fn move_page(&mut self, delta: isize) -> GuiAction {
        let index = self.page().index() as isize;
        let next = (index + delta).clamp(0, Page::ALL.len() as isize - 1) as usize;
        self.navigate_to_page(Page::ALL[next])
    }

    fn move_focus(&mut self, delta: isize) -> GuiAction {
        let controls = self.all_controls();
        if controls.is_empty() {
            return GuiAction::None;
        }
        let count = controls.len() as isize;
        self.focus = (self.focus as isize + delta).rem_euclid(count) as usize;
        if let Some(Control::Field(field)) = controls.get(self.focus) {
            self.field_cursor = self.state.field_char_len(*field);
        }
        if let Some(Control::List(list)) = controls.get(self.focus) {
            self.cursor = self.cursor.min(self.list_row_count(*list).saturating_sub(1));
        }
        self.ensure_focus_visible();
        GuiAction::Changed
    }

    fn activate_focused(&mut self) -> GuiAction {
        let Some(control) = self.focused_control() else {
            return GuiAction::None;
        };
        self.activate_control(control)
    }

    fn activate_control(&mut self, control: Control) -> GuiAction {
        match control {
            Control::Field(field) => {
                if let Some(error) = self.state.field_error(field).map(str::to_owned) {
                    self.status = Some(format!("{}: {error}", field.label()));
                    return GuiAction::Changed;
                }
                self.state.revalidate_fields(self.core);
                self.reset_preview_scroll();
                self.refresh_view();
                self.status = None;
                GuiAction::Changed
            }
            Control::Checkbox(checkbox) => self.toggle_checkbox(checkbox),
            Control::Choice(choice) => self.cycle_choice(choice, 1),
            Control::Button(button) => self.activate_button(button),
            Control::List(list) => self.activate_list_row(list, self.cursor),
        }
    }

    fn reset_preview_scroll(&mut self) {
        self.preview_scroll = 0;
    }

    fn toggle_checkbox(&mut self, checkbox: CheckboxId) -> GuiAction {
        match checkbox {
            CheckboxId::NicDhcp4 => {
                let index = self.state.selected_nic;
                self.state.toggle_nic_dhcp(self.core, index);
            }
            CheckboxId::NicIpv6 => {
                let index = self.state.selected_nic;
                self.state.toggle_nic_ipv6(self.core, index);
            }
            CheckboxId::NicStatic => {
                let index = self.state.selected_nic;
                self.state.toggle_nic_static(self.core, index);
                self.status = self.state.first_field_error();
            }
            CheckboxId::EphemeralDiskless => {
                self.core.ephemeral_diskless = !self.core.ephemeral_diskless;
                self.core.user_customized_nix = false;
                self.core.regenerate_or_patch_nix();
                self.state.refresh_from_core(self.core);
                self.refresh_view();
            }
            CheckboxId::DestructiveAck => {
                self.state.toggle_reset_ack(self.core);
                self.status = Some(if self.state.confirm_checkbox {
                    "destructive authorization checked".to_owned()
                } else {
                    "destructive authorization unchecked".to_owned()
                });
            }
        }
        GuiAction::Changed
    }

    fn cycle_choice(&mut self, choice: ChoiceId, delta: i32) -> GuiAction {
        let _ = delta;
        match choice {
            ChoiceId::Topology => {
                self.state.cycle_topology(self.core);
                self.refresh_view();
                self.ensure_focus_visible();
                self.status = Some(format!("topology: {}", self.state.topology.as_str()));
            }
            ChoiceId::EnrollmentMethod => {
                self.state.cycle_join_method(self.core);
                self.refresh_view();
            }
            ChoiceId::UnlockPolicy => {
                self.state.cycle_unlock_policy(self.core);
                self.refresh_view();
            }
            ChoiceId::WifiSecurity => {
                self.state.cycle_wifi_security(self.core);
                self.refresh_view();
            }
            ChoiceId::PackageSource => {
                match self.state.cycle_package_source(self.core) {
                    Ok(()) => self.status = None,
                    Err(error) => self.status = Some(format!("package source: {error}")),
                }
                self.refresh_view();
            }
        }
        GuiAction::Changed
    }

    fn activate_button(&mut self, button: ButtonId) -> GuiAction {
        match button {
            ButtonId::Back => self.move_page(-1),
            ButtonId::Next => self.move_page(1),
            ButtonId::Quit => GuiAction::Quit,
            ButtonId::WifiScan => {
                self.core.refresh_nics_from_hardware();
                self.state.refresh_from_core(self.core);
                let result = {
                    let mut integration = self.network_integration.borrow_mut();
                    self.state.scan_wifi(self.core, integration.as_mut())
                };
                match result {
                    Ok(message) => self.status = Some(message),
                    Err(error) => {
                        self.state.wifi_scan_status = format!("scan failed: {error}");
                        self.status = Some(self.state.wifi_scan_status.clone());
                    }
                }
                self.refresh_view();
                GuiAction::Changed
            }
            ButtonId::CheckConnectivity => {
                self.core.refresh_nics_from_hardware();
                self.state.refresh_from_core(self.core);
                let result = {
                    let mut integration = self.network_integration.borrow_mut();
                    self.state.check_connectivity(self.core, integration.as_mut())
                };
                match result {
                    Ok(message) => self.status = Some(message),
                    Err(error) => self.status = Some(format!("connectivity: {error}")),
                }
                self.refresh_view();
                GuiAction::Changed
            }
            ButtonId::Positions => {
                let apps = self.state.editor_apps();
                let windows = self.state.startup_windows.clone();
                let editor: Box<dyn PositionsEditor> = match &self.positions_factory {
                    Some(factory) => factory(apps, windows),
                    None => default_positions_factory()(apps, windows),
                };
                *self.editor.borrow_mut() = Some(editor);
                self.editor_drag = false;
                self.status = Some(
                    "Positions editor: move/resize dummy windows, change workspace/z-order/resolution, Save or cancel"
                        .to_owned(),
                );
                GuiAction::Changed
            }
            ButtonId::ResetDesktop => {
                self.state.reset_desktop(self.core);
                self.refresh_view();
                if !self.restore_preview() {
                    let _ = self.write_preview();
                }
                self.status = Some("desktop settings reset to defaults".to_owned());
                GuiAction::Changed
            }
            ButtonId::Apply => self.attempt_commit(),
        }
    }

    fn attempt_commit(&mut self) -> GuiAction {
        if let Err(error) = self.state.prepare_commit(self.core) {
            self.status = Some(format!("blocked: {error}"));
            self.apply_phase = ApplyPhase::Failed(error);
            return GuiAction::None;
        }
        if !self.core.factory_reset_authorized() {
            self.status = Some("blocked: factory-reset authorization is not satisfied".to_owned());
            self.apply_phase = ApplyPhase::Failed("factory-reset authorization missing".to_owned());
            return GuiAction::None;
        }
        self.authorization = Some(CommitAuthorization {
            factory_reset: self.core.factory_reset_authorized(),
            destructive: true,
            reentry: self.core.is_reentry(),
            checkbox: self.core.reset_ack_checkbox,
            phrase: if self.core.reset_phrase_required() {
                Some(self.core.reset_confirm_phrase.clone())
            } else {
                None
            },
        });
        self.apply_phase = ApplyPhase::Validating;
        self.status = Some(if self.core.reset_phrase_required() {
            "factory-reset authorization confirmed (checkbox + ERASE)".to_owned()
        } else {
            "factory-reset authorization confirmed (checkbox)".to_owned()
        });
        self.refresh_view();
        GuiAction::Commit
    }

    fn activate_list_row(&mut self, list: ListId, row: usize) -> GuiAction {
        let count = self.list_row_count(list);
        if count == 0 {
            return GuiAction::None;
        }
        let row = row.min(count - 1);
        self.cursor = row;
        match list {
            ListId::Nics => {
                self.state.select_nic(row);
                self.state.revalidate_fields(self.core);
                self.field_cursor = 0;
                if let Some(nic) = self.state.active_nic() {
                    self.status = Some(format!("selected interface {}", nic.name));
                }
            }
            ListId::Wifi => {
                match self.state.select_wifi(self.core, row) {
                    Ok(()) => {
                        if let Some(network) = self.state.wifi_networks.get(row) {
                            self.status = Some(format!("selected Wi-Fi {}", network.ssid));
                        }
                    }
                    Err(error) => self.status = Some(format!("Wi-Fi: {error}")),
                }
                self.refresh_view();
            }
            ListId::Services => {
                let services = self.state.service_rows().to_vec();
                if let Some(service) = services.get(row) {
                    let id = service.id.clone();
                    let was_on = self.state.service_enabled(&id);
                    match self.state.toggle_service(self.core, &id) {
                        Ok(()) => {
                            self.refresh_view();
                            self.status = Some(format!(
                                "service {} {}",
                                id,
                                if was_on { "disabled" } else { "enabled" }
                            ));
                        }
                        Err(error) => self.status = Some(format!("service {id}: {error}")),
                    }
                }
            }
            ListId::Packages => {
                let packages = self.state.package_rows().to_vec();
                if let Some(package) = packages.get(row) {
                    let package_id = package.id.clone();
                    match self.state.request_package_toggle(self.core, &package_id) {
                        Ok(outcome) => self.handle_cascade_outcome(outcome, "package"),
                        Err(error) => self.status = Some(format!("package {package_id}: {error}")),
                    }
                    self.refresh_view();
                }
            }
            ListId::AutoStart => {
                let apps = self.state.catalog.autostart_apps();
                if let Some(app) = apps.get(row) {
                    let app_id = app.id.clone();
                    let name = app.name.clone();
                    match self.state.toggle_autostart_app(self.core, &app_id) {
                        Ok(()) => {
                            self.refresh_view();
                            self.status = Some(format!("auto-start {} toggled", name));
                        }
                        Err(error) => self.status = Some(format!("auto-start {name}: {error}")),
                    }
                }
            }
            ListId::Desktop => {
                self.desktop_cursor = row;
                if self.state.desktop_edit.is_some() {
                    self.field_cursor = self
                        .state
                        .desktop_edit
                        .as_ref()
                        .map(|edit| edit.text.chars().count())
                        .unwrap_or(0);
                    return GuiAction::Changed;
                }
                let before = self.core.desktop.settings.clone();
                let result = self.state.activate_desktop_control(self.core, row);
                match result {
                    Ok(()) => {
                        if let Some(edit) = self.state.desktop_edit.clone() {
                            self.field_cursor = edit.text.chars().count();
                            self.status = Some(format!("editing services.desktop.{}", edit.path));
                        } else {
                            self.status = Some("desktop setting updated".to_owned());
                        }
                        self.preview_after_settings_change(before);
                    }
                    Err(error) => self.status = Some(format!("services.desktop: {error}")),
                }
                self.refresh_view();
            }
            ListId::Rio => {
                let result = self.state.activate_rio_control(self.core, row);
                match result {
                    Ok(()) => {
                        self.status = Some("rio desktop behavior updated".to_owned());
                        let _ = self.write_preview();
                    }
                    Err(error) => self.status = Some(format!("services.desktop: {error}")),
                }
                self.refresh_view();
            }
            ListId::StorageDisks => {
                self.core.selected_disk_idx = Some(row);
                self.core.ephemeral_diskless = false;
                self.core.user_customized_nix = false;
                self.core.regenerate_or_patch_nix();
                self.state.refresh_from_core(self.core);
                self.refresh_view();
                self.status = Some(format!(
                    "selected disk {}",
                    self.core.hw.disks.get(row).map(|disk| disk.dev_dir.as_str()).unwrap_or("?")
                ));
            }
        }
        GuiAction::Changed
    }

    fn handle_cascade_outcome(&mut self, outcome: Option<CascadeOutcome>, noun: &str) {
        self.state.refresh_from_core(self.core);
        self.refresh_view();
        if self.state.dialog.is_some() {
            self.dialog_continue_focus = true;
            self.status = Some("dependency warning: confirm cascade".to_owned());
            return;
        }
        if let Some(outcome) = outcome {
            if !outcome.removed_services.is_empty() || !outcome.removed_autostart.is_empty() {
                self.status = Some(format!(
                    "deselected {noun} {} and cascaded services:{} autostart:{}",
                    outcome.package_id,
                    if outcome.removed_services.is_empty() {
                        " none".to_owned()
                    } else {
                        format!(" {}", outcome.removed_services.join(", "))
                    },
                    if outcome.removed_autostart.is_empty() {
                        " none".to_owned()
                    } else {
                        format!(" {}", outcome.removed_autostart.join(", "))
                    }
                ));
            } else {
                self.status = Some(format!("{noun} {} updated", outcome.package_id));
            }
        }
    }

    fn dialog_activate(&mut self, cont: bool) -> GuiAction {
        match self.state.confirm_dialog(self.core, cont) {
            Ok(outcome) => {
                if cont {
                    self.handle_cascade_outcome(outcome, "package");
                } else {
                    self.status = Some("dependency warning cancelled".to_owned());
                }
            }
            Err(error) => self.status = Some(format!("dependency cascade: {error}")),
        }
        self.refresh_view();
        GuiAction::Changed
    }

    fn editor_save(&mut self) -> GuiAction {
        let result = {
            let editor = self.editor.borrow();
            let Some(editor) = editor.as_ref() else { return GuiAction::None };
            match editor.validate() {
                Ok(()) => match editor.startup_placements() {
                    Ok(Some(placements)) => Ok((Some(placements), editor.startup_windows())),
                    Ok(None) => Ok((None, editor.startup_windows())),
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            }
        };
        match result {
            Ok((placements, windows)) => {
                let save = match placements {
                    Some(placements) => self.state.save_positions_placements(self.core, placements),
                    None => self.state.save_positions_windows(self.core, windows),
                };
                match save {
                    Ok(()) => {
                        *self.editor.borrow_mut() = None;
                        self.editor_drag = false;
                        self.refresh_view();
                        self.status = Some(format!(
                            "positions saved: {} startupWindows entry(ies)",
                            self.state.startup_windows.len()
                        ));
                        GuiAction::Changed
                    }
                    Err(error) => {
                        self.status = Some(format!("positions invalid: {error}"));
                        self.edit_phase_failed(error);
                        GuiAction::Changed
                    }
                }
            }
            Err(error) => {
                self.status = Some(format!("positions invalid: {error}"));
                self.edit_phase_failed(error);
                GuiAction::Changed
            }
        }
    }

    fn edit_phase_failed(&mut self, error: String) {
        self.state.apply_notice = Some(error);
    }

    fn editor_cancel(&mut self) -> GuiAction {
        *self.editor.borrow_mut() = None;
        self.editor_drag = false;
        self.status = Some("positions cancelled; layout unchanged".to_owned());
        GuiAction::Changed
    }

    fn editor_key_for(&self, key: &str, shift: bool) -> Option<EditorKey> {
        let _ = shift;
        match key {
            "tab" => Some(EditorKey::Tab),
            "backtab" => Some(EditorKey::BackTab),
            "left" => Some(EditorKey::Left),
            "right" => Some(EditorKey::Right),
            "up" => Some(EditorKey::Up),
            "down" => Some(EditorKey::Down),
            "r" => Some(EditorKey::ToggleResizeMode),
            "g" => Some(EditorKey::ToggleGridSnap),
            "home" => Some(EditorKey::Raise),
            "end" => Some(EditorKey::Lower),
            "z" => Some(EditorKey::CycleZOrder),
            "]" | "pageup" => Some(EditorKey::WorkspaceNext),
            "[" | "pagedown" => Some(EditorKey::WorkspacePrev),
            "delete" | "backspace" => Some(EditorKey::Delete),
            "c" => Some(EditorKey::CycleResolution),
            "m" => Some(EditorKey::ToggleGeometryMode),
            _ => None,
        }
    }

    fn handle_editor_key(&mut self, event: &KeyDownEvent) -> GuiAction {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            return self.editor_cancel();
        }
        if key == "s" || (key == "enter" && event.keystroke.modifiers.control) {
            return self.editor_save();
        }
        let Some(editor_key) = self.editor_key_for(key, event.keystroke.modifiers.shift) else {
            return GuiAction::None;
        };
        let result = {
            let mut editor = self.editor.borrow_mut();
            let Some(editor) = editor.as_mut() else { return GuiAction::None };
            editor.handle_key(editor_key)
        };
        if !result.warnings.is_empty() {
            self.status = Some(result.warnings.join("; "));
        }
        if result.changed || !result.warnings.is_empty() {
            GuiAction::Changed
        } else {
            GuiAction::None
        }
    }

    fn handle_desktop_edit_key(&mut self, event: &KeyDownEvent) -> GuiAction {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.state.cancel_desktop_edit();
            self.status = Some("desktop edit cancelled".to_owned());
            return GuiAction::Changed;
        }
        if key == "enter" {
            let before = self.core.desktop.settings.clone();
            match self.state.commit_desktop_edit(self.core) {
                Ok(()) => {
                    self.refresh_view();
                    self.status = Some("desktop setting updated".to_owned());
                    self.preview_after_settings_change(before);
                }
                Err(error) => {
                    self.status = Some(format!("services.desktop: {error}"));
                }
            }
            return GuiAction::Changed;
        }
        if key == "backspace" {
            let Some(edit) = self.state.desktop_edit.clone() else { return GuiAction::None };
            let mut chars: Vec<char> = edit.text.chars().collect();
            let at = self.field_cursor.min(chars.len());
            if at > 0 {
                chars.remove(at - 1);
                self.field_cursor = at - 1;
            }
            let text: String = chars.into_iter().collect();
            let before = self.core.desktop.settings.clone();
            match self.state.update_desktop_edit_text(self.core, &text) {
                Ok(()) => {
                    self.status = Some("desktop setting updated".to_owned());
                    self.preview_after_settings_change(before);
                }
                Err(error) => self.status = Some(format!("services.desktop: {error}")),
            }
            self.refresh_view();
            return GuiAction::Changed;
        }
        if key == "delete" {
            let Some(edit) = self.state.desktop_edit.clone() else { return GuiAction::None };
            let mut chars: Vec<char> = edit.text.chars().collect();
            let at = self.field_cursor.min(chars.len());
            if at < chars.len() {
                chars.remove(at);
            }
            let text: String = chars.into_iter().collect();
            let before = self.core.desktop.settings.clone();
            match self.state.update_desktop_edit_text(self.core, &text) {
                Ok(()) => {
                    self.status = Some("desktop setting updated".to_owned());
                    self.preview_after_settings_change(before);
                }
                Err(error) => self.status = Some(format!("services.desktop: {error}")),
            }
            self.refresh_view();
            return GuiAction::Changed;
        }
        if key == "left" {
            self.field_cursor = self.field_cursor.saturating_sub(1);
            return GuiAction::Changed;
        }
        if key == "right" {
            let Some(edit) = self.state.desktop_edit.clone() else { return GuiAction::None };
            self.field_cursor = (self.field_cursor + 1).min(edit.text.chars().count());
            return GuiAction::Changed;
        }
        if key == "home" {
            self.field_cursor = 0;
            return GuiAction::Changed;
        }
        if key == "end" {
            let Some(edit) = self.state.desktop_edit.clone() else { return GuiAction::None };
            self.field_cursor = edit.text.chars().count();
            return GuiAction::Changed;
        }
        if let Some(text) = key_text(event) {
            let Some(edit) = self.state.desktop_edit.clone() else { return GuiAction::None };
            let mut chars: Vec<char> = edit.text.chars().collect();
            let at = self.field_cursor.min(chars.len());
            for ch in text.chars() {
                if ch.is_control() {
                    continue;
                }
                chars.insert(at, ch);
            }
            self.field_cursor = (at + text.chars().count()).min(chars.len());
            let new_text: String = chars.into_iter().collect();
            let before = self.core.desktop.settings.clone();
            match self.state.update_desktop_edit_text(self.core, &new_text) {
                Ok(()) => {
                    self.status = Some("desktop setting updated".to_owned());
                    self.preview_after_settings_change(before);
                }
                Err(error) => self.status = Some(format!("services.desktop: {error}")),
            }
            self.refresh_view();
            return GuiAction::Changed;
        }
        GuiAction::None
    }

    /// Feed one key.
    pub fn handle_key(&mut self, event: &KeyDownEvent) -> GuiAction {
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control;
        if self.editor.borrow().is_some() {
            return self.handle_editor_key(event);
        }
        if self.state.dialog.is_some() {
            match key {
                "left" | "right" | "tab" | "backtab" => {
                    self.dialog_continue_focus = !self.dialog_continue_focus;
                    GuiAction::Changed
                }
                "y" => self.dialog_activate(true),
                "n" | "escape" => self.dialog_activate(false),
                "enter" | "space" => self.dialog_activate(self.dialog_continue_focus),
                "q" if ctrl => GuiAction::Quit,
                _ => GuiAction::None,
            }
        } else if self.state.desktop_edit.is_some() && self.page() == Page::Desktop {
            self.handle_desktop_edit_key(event)
        } else if (ctrl && key == "q") || key == "escape" {
            GuiAction::Quit
        } else if event.keystroke.modifiers.alt && (key == "up" || key == "down") {
            let delta = if key == "up" { -60 } else { 60 };
            self.set_page_scroll(self.page_scroll + delta)
        } else if key == "pageup" || (ctrl && key == "backtab") {
            self.move_page(-1)
        } else if key == "pagedown" || (ctrl && key == "tab") {
            self.move_page(1)
        } else if key == "tab" {
            self.move_focus(1)
        } else if key == "backtab" {
            self.move_focus(-1)
        } else {
            let focused = self.focused_control();
            match focused.clone() {
                Some(Control::Field(field)) => self.handle_field_key(field, event),
                Some(Control::List(list)) => self.handle_list_key(list, event),
                Some(Control::Choice(choice)) => self.handle_choice_key(choice, event),
                Some(Control::Checkbox(checkbox)) => match key {
                    "up" => self.move_focus(-1),
                    "down" => self.move_focus(1),
                    "space" | "enter" => self.toggle_checkbox(checkbox),
                    "left" => self.move_page(-1),
                    "right" => self.move_page(1),
                    "q" => GuiAction::Quit,
                    _ => GuiAction::None,
                },
                Some(Control::Button(button)) => match key {
                    "up" => self.move_focus(-1),
                    "down" => self.move_focus(1),
                    "space" | "enter" => self.activate_button(button),
                    "left" => self.move_page(-1),
                    "right" => self.move_page(1),
                    "q" => GuiAction::Quit,
                    _ => GuiAction::None,
                },
                None => match key {
                    "space" | "enter" => self.activate_focused(),
                    "q" => GuiAction::Quit,
                    "up" => self.move_focus(-1),
                    "down" => self.move_focus(1),
                    "right" => self.move_page(1),
                    "left" => self.move_page(-1),
                    _ => GuiAction::None,
                },
            }
        }
    }

    fn handle_field_key(&mut self, field: FieldId, event: &KeyDownEvent) -> GuiAction {
        let key = event.keystroke.key.as_str();
        match key {
            "up" => return self.move_focus(-1),
            "down" => return self.move_focus(1),
            "left" => {
                self.field_cursor = self.field_cursor.saturating_sub(1);
                return GuiAction::Changed;
            }
            "right" => {
                self.field_cursor = (self.field_cursor + 1).min(self.state.field_char_len(field));
                return GuiAction::Changed;
            }
            "home" => {
                self.field_cursor = 0;
                return GuiAction::Changed;
            }
            "end" => {
                self.field_cursor = self.state.field_char_len(field);
                return GuiAction::Changed;
            }
            "backspace" => {
                self.field_cursor = self.state.backspace_field(self.core, field, self.field_cursor);
                if let Some(error) = self.state.field_error(field).map(str::to_owned) {
                    self.status = Some(format!("{}: {error}", field.label()));
                } else {
                    self.status = None;
                }
                self.refresh_view();
                return GuiAction::Changed;
            }
            "delete" => {
                self.field_cursor = self.state.delete_field(self.core, field, self.field_cursor);
                if let Some(error) = self.state.field_error(field).map(str::to_owned) {
                    self.status = Some(format!("{}: {error}", field.label()));
                } else {
                    self.status = None;
                }
                self.refresh_view();
                return GuiAction::Changed;
            }
            "enter" => return self.activate_control(Control::Field(field)),
            "space" => {
                self.field_cursor = self.state.insert_field_char(self.core, field, self.field_cursor, ' ');
                self.after_field_edit(field);
                return GuiAction::Changed;
            }
            _ => {}
        }
        if let Some(text) = key_text(event)
            && !text.is_empty()
            && text.chars().all(|ch| !ch.is_control())
        {
            for ch in text.chars() {
                self.field_cursor =
                    self.state.insert_field_char(self.core, field, self.field_cursor, ch);
            }
            self.after_field_edit(field);
            return GuiAction::Changed;
        }
        if key == "q" && event.keystroke.modifiers.shift {
            return GuiAction::Quit;
        }
        GuiAction::None
    }

    fn after_field_edit(&mut self, field: FieldId) {
        if let Some(error) = self.state.field_error(field).map(str::to_owned) {
            self.status = Some(format!("{}: {error}", field.label()));
        } else {
            self.status = None;
        }
        if matches!(field, FieldId::Sysname | FieldId::Domain | FieldId::Endpoint) {
            self.reset_preview_scroll();
        }
        self.refresh_view();
    }

    fn handle_list_key(&mut self, list: ListId, event: &KeyDownEvent) -> GuiAction {
        let key = event.keystroke.key.as_str();
        let count = self.list_row_count(list);
        match key {
            "up" => {
                self.cursor = self.cursor.saturating_sub(1).min(count.saturating_sub(1));
                self.ensure_list_cursor_visible(list);
                self.ensure_focus_visible();
                GuiAction::Changed
            }
            "down" => {
                if count > 0 {
                    self.cursor = (self.cursor + 1).min(count - 1);
                }
                self.ensure_list_cursor_visible(list);
                self.ensure_focus_visible();
                GuiAction::Changed
            }
            "home" => {
                self.cursor = 0;
                self.ensure_list_cursor_visible(list);
                GuiAction::Changed
            }
            "end" => {
                self.cursor = count.saturating_sub(1);
                self.ensure_list_cursor_visible(list);
                GuiAction::Changed
            }
            "space" | "enter" => self.activate_list_row(list, self.cursor),
            "left" if list == ListId::Desktop || list == ListId::Rio => {
                if list == ListId::Desktop {
                    let before = self.core.desktop.settings.clone();
                    if let Err(error) =
                        self.state.adjust_desktop_control(self.core, self.cursor, -1)
                    {
                        self.status = Some(format!("services.desktop: {error}"));
                    } else {
                        self.refresh_view();
                        self.preview_after_settings_change(before);
                    }
                }
                GuiAction::Changed
            }
            "right" if list == ListId::Desktop || list == ListId::Rio => {
                if list == ListId::Desktop {
                    let before = self.core.desktop.settings.clone();
                    if let Err(error) =
                        self.state.adjust_desktop_control(self.core, self.cursor, 1)
                    {
                        self.status = Some(format!("services.desktop: {error}"));
                    } else {
                        self.refresh_view();
                        self.preview_after_settings_change(before);
                    }
                }
                GuiAction::Changed
            }
            "right" => self.move_page(1),
            "left" => self.move_page(-1),
            "q" => GuiAction::Quit,
            _ => GuiAction::None,
        }
    }

    fn handle_choice_key(&mut self, choice: ChoiceId, event: &KeyDownEvent) -> GuiAction {
        let key = event.keystroke.key.as_str();
        match key {
            "up" => self.move_focus(-1),
            "down" => self.move_focus(1),
            "space" | "enter" | "right" => self.cycle_choice(choice, 1),
            "left" => self.move_page(-1),
            "q" => GuiAction::Quit,
            _ => GuiAction::None,
        }
    }

    /// Build the scene.
    pub fn build_scene(&self) -> Scene {
        let theme = self.sync_theme();
        self.painter.begin_frame();
        let mut scene = Scene::new(Rectangle::from_coords(0, 0, self.width, self.height));
        let layout = self.compute_layout_with_scroll_and_theme(self.page_scroll, &theme);
        {
            let mut w = Widgets::new(&mut scene, &self.painter, theme);
            w.fill(Rectangle::from_coords(0, 0, self.width, self.height), theme.bg);
            w.fill(layout.sidebar, theme.sidebar_bg);
            let badge_text = format!("SAS {}  {}", self.sas.hex_code, self.sas.word_code);
            let badge_width = (self.painter.text_width(&badge_text, 1) + 16)
                .max(180)
                .min((self.width - 28).max(1));
            let badge_right = self.width - 14;
            let badge = Rectangle::from_coords(
                badge_right - badge_width,
                6,
                badge_right,
                layout.header.max.y - 6,
            );
            w.header(
                Rectangle::from_coords(0, 0, (badge.min.x - 10).max(0), layout.header.max.y),
                &format!("Plan r9 installer — {}", self.page().title()),
                "First-boot wizard • apply is destructive only after confirmation at step 9",
            );
            w.badge(badge, &badge_text, true);
            // Sidebar nine steps with real labels.
            let cell_h = self.cell_h();
            for (index, step) in Page::ALL.iter().enumerate() {
                let rect = layout.steps[index];
                let selected = index == self.step_index;
                w.control_panel(
                    rect,
                    if selected { theme.selected_bg } else { theme.sidebar_bg },
                    if selected { theme.accent } else { theme.border },
                    [theme.control_radius; 4],
                );
                if selected {
                    let bar_w = theme.border_width.max(2.0) as i32;
                    w.fill(
                        Rectangle::from_coords(
                            rect.min.x - bar_w,
                            rect.min.y + 4,
                            rect.min.x,
                            rect.max.y - 4,
                        ),
                        theme.accent,
                    );
                }
                let title_rect = Rectangle::from_coords(
                    rect.min.x + 8,
                    rect.min.y,
                    rect.max.x - 4,
                    (rect.min.y + cell_h).min(rect.max.y),
                );
                w.label_in_rect(
                    title_rect,
                    &format!("{}. {}", index + 1, step.short_title()),
                    if selected { theme.accent } else { theme.text },
                    1,
                    0,
                );
                let hint = match step {
                    Page::Welcome => "no mutation",
                    Page::Identity => "domain topology",
                    Page::UserNetwork => "user + NIC/Wi-Fi",
                    Page::Desktop => "theme/fonts/effects",
                    Page::Services => "catalog multi-select",
                    Page::Packages => "provenance/deps",
                    Page::AutoStart => "apps + Positions",
                    Page::Review => "exact Nix + storage",
                    Page::Commit => "ERASE confirm",
                };
                w.label_in_rect(
                    Rectangle::from_coords(
                        rect.min.x + 16,
                        (rect.min.y + cell_h).min(rect.max.y),
                        rect.max.x - 4,
                        rect.max.y - 1,
                    ),
                    hint,
                    theme.muted,
                    1,
                    0,
                );
            }
            // Footer baseline and status bar.
            w.fill(layout.footer, theme.surface_bg);
            w.fill(
                Rectangle::from_coords(0, layout.footer.min.y, self.width, layout.footer.min.y + 1),
                theme.border,
            );
            if let Some(status_rect) = layout.status_rect {
                let status = self
                    .status
                    .clone()
                    .or_else(|| {
                        matches!(self.page(), Page::Identity | Page::UserNetwork | Page::Commit)
                            .then(|| self.state.first_field_error())
                            .flatten()
                    })
                    .unwrap_or_default();
                let is_error = self.status.as_deref().is_some_and(|value| {
                    value.contains("blocked")
                        || value.contains("failed")
                        || value.contains("invalid")
                        || value.contains("required")
                        || value.contains("error")
                        || value.starts_with("validation")
                }) || self.state.first_field_error().is_some();
                w.fill(status_rect, if is_error { theme.danger_bg } else { theme.status_ok_bg });
                w.label_in_rect(
                    status_rect,
                    &status,
                    if is_error { theme.warn } else { theme.text },
                    1,
                    8,
                );
            }
            // Page controls, decorations and lists are clipped to the
            // scrollable content viewport; footer buttons stay outside it.
            w.set_clip(Some(layout.content));
            for entry in &layout.controls[..layout.page_control_count] {
                self.paint_control(&mut w, entry, &layout);
            }
            self.paint_page(&mut w, &layout);
            for list in &layout.lists {
                self.paint_list(&mut w, list);
            }
            w.set_clip(None);
            for entry in &layout.controls[layout.page_control_count..] {
                self.paint_control(&mut w, entry, &layout);
            }
            if let Some(bar) = &layout.scrollbar {
                w.fill_rounded(bar.track, theme.scrollbar_track, theme.scrollbar_track_radius);
                w.fill_rounded(bar.thumb, theme.scrollbar_thumb, theme.scrollbar_thumb_radius);
            }
            // Dialog.
            if let (Some(dialog), Some(dialog_layout)) = (&self.state.dialog, &layout.dialog) {
                w.fill(
                    Rectangle::from_coords(0, 0, self.width, self.height),
                    theme.overlay,
                );
                w.panel(dialog_layout.panel, theme.card, theme.warn, [theme.panel_radius; 4]);
                let title_h = self.painter.cell_height(2);
                let title_rect = Rectangle::from_coords(
                    dialog_layout.panel.min.x + 18,
                    dialog_layout.panel.min.y + 12,
                    dialog_layout.panel.max.x - 18,
                    dialog_layout.panel.min.y + 12 + title_h,
                );
                w.label_in_rect(title_rect, "Dependency warning", theme.warn, 2, 0);
                let message_rect = Rectangle::from_coords(
                    dialog_layout.panel.min.x + 18,
                    title_rect.max.y + 8,
                    dialog_layout.panel.max.x - 18,
                    dialog_layout.panel.max.y - 58,
                );
                w.wrapped(message_rect, &dialog.message, theme.text, 1, 0);
                w.button(
                    dialog_layout.continue_rect,
                    "Continue",
                    self.dialog_continue_focus,
                    true,
                    true,
                );
                w.button(
                    dialog_layout.cancel_rect,
                    "Cancel",
                    !self.dialog_continue_focus,
                    true,
                    false,
                );
            }
            // Positions editor modal.
            if let Some(editor_layout) = &layout.editor
                && let Some(editor) = self.editor.borrow().as_ref()
            {
                    let canvas = editor.canvas();
                    w.fill(
                        Rectangle::from_coords(0, 0, self.width, self.height),
                        theme.overlay,
                    );
                    w.panel(editor_layout.panel, theme.card, theme.accent, [theme.panel_radius; 4]);
                    let title_h = self.painter.cell_height(2);
                    let title_rect = Rectangle::from_coords(
                        editor_layout.panel.min.x + 16,
                        editor_layout.panel.min.y + 10,
                        editor_layout.panel.max.x - 16,
                        editor_layout.panel.min.y + 10 + title_h,
                    );
                    w.label_in_rect(
                        title_rect,
                        &format!(
                            "{} — {} ({}, {}, grid {})",
                            editor.title(),
                            canvas.resolution,
                            canvas.geometry_mode,
                            canvas.interaction_mode,
                            if canvas.grid_snap { "on" } else { "off" }
                        ),
                        theme.text,
                        2,
                        0,
                    );
                    w.panel(
                        editor_layout.canvas,
                        theme.editor_canvas_bg,
                        theme.border,
                        [theme.control_radius; 4],
                    );
                    self.paint_editor_canvas(&mut w, editor_layout.canvas, &canvas);
                    let help_rect = Rectangle::from_coords(
                        editor_layout.canvas.max.x + 12,
                        editor_layout.canvas.min.y,
                        editor_layout.panel.max.x - 16,
                        editor_layout.canvas.max.y,
                    );
                    let help = "Move dummy windows; resize mode [r]; grid [g]; focus [Tab]; workspace [ / ]; z-order [z], raise [Home], lower [End]; delete [Delete]; Save [s], Cancel [Esc]. Mouse drag/resize updates the same pure layout model.";
                    w.wrapped(help_rect, help, theme.muted, 1, 0);
                    if let Some(notice) = &canvas.notice {
                        w.wrapped(
                            Rectangle::from_coords(
                                help_rect.min.x,
                                help_rect.min.y + self.line_h() * 7,
                                help_rect.max.x,
                                help_rect.max.y,
                            ),
                            notice,
                            theme.warn,
                            1,
                            0,
                        );
                    }
                    w.button(editor_layout.save_rect, "Save", true, canvas.notice.is_none(), false);
                    w.button(editor_layout.cancel_rect, "Cancel", false, true, false);
            }
        }
        scene
    }

    fn paint_control(&self, w: &mut Widgets<'_>, entry: &LayoutControl, layout: &GuiLayout) {
        let focused = self.focused_control().as_ref() == Some(&entry.control);
        let theme = w.theme;
        match &entry.control {
            Control::Field(field) => {
                let focused_now = focused;
                let cursor = if focused_now { Some(self.field_cursor) } else { None };
                let error = self.state.field_error(*field);
                let visible = self.state.field_visible(*field);
                if *field == FieldId::ErasePhrase && self.state.reentry {
                    w.text_field(
                        entry.rect,
                        "type ERASE",
                        &visible,
                        focused_now,
                        false,
                        error,
                        cursor,
                    );
                } else {
                    w.text_field(
                        entry.rect,
                        field.label(),
                        &visible,
                        focused_now,
                        field.is_secret(),
                        error,
                        cursor,
                    );
                }
            }
            Control::Checkbox(checkbox) => {
                w.checkbox(
                    entry.rect,
                    self.checkbox_checked_real(*checkbox),
                    &self.checkbox_label(*checkbox),
                    focused,
                    true,
                );
            }
            Control::Choice(choice) => {
                let (label, value) = self.choice_label(*choice);
                w.control_panel(
                    entry.rect,
                    if focused { theme.focus_bg } else { theme.card },
                    if focused { theme.accent } else { theme.border },
                    [theme.control_radius; 4],
                );
                let label_w = (self.painter.text_width(&label, 1) + 16)
                    .min(entry.rect.dx() / 2)
                    .max(60);
                let label_rect = Rectangle::from_coords(
                    entry.rect.min.x + 8,
                    entry.rect.min.y,
                    entry.rect.min.x + 8 + label_w,
                    entry.rect.max.y,
                );
                w.label_in_rect(label_rect, &label, theme.muted, 1, 0);
                let value_rect = Rectangle::from_coords(
                    label_rect.max.x + 4,
                    entry.rect.min.y,
                    entry.rect.max.x - 8,
                    entry.rect.max.y,
                );
                w.label_in_rect(
                    value_rect,
                    &format!("{value}  (Space/←→ to change)"),
                    theme.text,
                    1,
                    0,
                );
            }
            Control::Button(button) => {
                let label = self.button_label(*button, &entry.control);
                w.button(
                    entry.rect,
                    &label,
                    focused,
                    true,
                    matches!(button, ButtonId::Apply | ButtonId::Quit),
                );
            }
            Control::List(_) => {}
        }
        let _ = layout;
    }

    fn checkbox_checked_real(&self, checkbox: CheckboxId) -> bool {
        match checkbox {
            CheckboxId::NicDhcp4 => self.state.active_nic().is_some_and(|nic| nic.dhcp_v4),
            CheckboxId::NicIpv6 => self.state.active_nic().is_some_and(|nic| nic.ipv6_slaac),
            CheckboxId::NicStatic => self.state.active_nic().is_some_and(|nic| nic.static_mode),
            CheckboxId::EphemeralDiskless => self.core.ephemeral_diskless,
            CheckboxId::DestructiveAck => self.state.confirm_checkbox,
        }
    }

    fn paint_list(&self, w: &mut Widgets<'_>, list: &ListLayout) {
        let focused = self.focused_control() == Some(Control::List(list.id));
        let theme = w.theme;
        let header_h = self.list_header_h();
        let header_rect = Rectangle::from_coords(
            list.rect.min.x,
            list.rect.min.y,
            list.rect.max.x,
            list.rect.min.y + header_h,
        );
        w.label_in_rect(
            header_rect,
            self.list_title(list.id),
            if focused { theme.accent } else { theme.muted },
            1,
            2,
        );
        if list.rows.is_empty() {
            let inset = 4 + theme.item_inset;
            let row_rect = Rectangle::from_coords(
                list.rect.min.x + inset,
                list.rect.min.y + header_h,
                list.rect.max.x - inset,
                list.rect.min.y + header_h + self.row_h() - 2,
            );
            let placeholder = match list.id {
                ListId::Nics => "(no network interfaces probed)",
                ListId::Wifi => "(no Wi-Fi networks; press Scan Wi-Fi)",
                _ => "(empty)",
            };
            w.control_panel(row_rect, theme.card, theme.border, [theme.control_radius; 4]);
            w.label_in_rect(row_rect, placeholder, theme.muted, 1, 6);
        }
        for (row, rect) in &list.rows {
            let (primary, secondary, checked) = self.list_row_parts(list.id, *row);
            let selected =
                focused && *row == self.cursor.min(self.list_row_count(list.id).saturating_sub(1));
            let editing = list.id == ListId::Desktop
                && self.state.desktop_edit.as_ref().is_some_and(|edit| {
                    let controls = self.state.desktop_controls();
                    controls.get(*row).is_some_and(|control| control.path == edit.path)
                });
            if editing && let Some(edit) = &self.state.desktop_edit {
                let value = desktop_edit_display_text(&edit.text, self.field_cursor);
                let display = format!(
                    "{} = {} [editing services.desktop.{}]",
                    self.state
                        .desktop_controls()
                        .get(*row)
                        .map(|control| control.label.clone())
                        .unwrap_or_default(),
                    value,
                    edit.path
                );
                w.list_row(*rect, &display, "", true, true, None);
            } else {
                w.list_row(*rect, &primary, &secondary, selected, selected, checked);
            }
        }
        if let Some(bar) = &list.scrollbar {
            w.fill_rounded(bar.track, theme.scrollbar_track, theme.scrollbar_track_radius);
            w.fill_rounded(bar.thumb, theme.scrollbar_thumb, theme.scrollbar_thumb_radius);
        }
    }

    fn paint_page(&self, w: &mut Widgets<'_>, layout: &GuiLayout) {
        let content = layout.content;
        let theme = w.theme;
        let cell_h = self.cell_h();
        let strip_h = (cell_h + 4).max(18);
        match self.page() {
            Page::Welcome => {
                let panel = Rectangle::from_coords(
                    content.min.x,
                    content.min.y,
                    content.max.x,
                    content.max.y,
                );
                w.panel(panel, theme.card, theme.border, [theme.panel_radius; 4]);
                let title_h = self.painter.cell_height(2);
                let mut y = panel.min.y + 18;
                w.label_in_rect(
                    Rectangle::from_coords(panel.min.x + 18, y, panel.max.x - 18, y + title_h),
                    "Plan r9 first-boot provisioning",
                    theme.text,
                    2,
                    0,
                );
                y += title_h + 12;
                for line in welcome_lines(self.core) {
                    let rect = Rectangle::from_coords(
                        panel.min.x + 18,
                        y,
                        panel.max.x - 18,
                        panel.max.y - 18,
                    );
                    w.wrapped(
                        rect,
                        &line,
                        if line.starts_with("RE-ENTRY") { theme.warn } else { theme.text },
                        1,
                        0,
                    );
                    let chars_per_line = ((rect.dx() / self.cell_w()).max(1)) as usize;
                    let line_count = wrap_text(&line, chars_per_line).len().max(1);
                    y += line_count as i32 * self.line_h() + 8;
                }
                if self.state.reentry {
                    let warn_h = (cell_h * 2 + 26).max(54);
                    let warn_rect = Rectangle::from_coords(
                        panel.min.x + 18,
                        panel.max.y - warn_h - 16,
                        panel.max.x - 18,
                        panel.max.y - 16,
                    );
                    w.control_panel(
                        warn_rect,
                        theme.danger_bg,
                        theme.warn,
                        [theme.control_radius; 4],
                    );
                    w.label_in_rect(
                        warn_rect,
                        "Re-entry on gen-0000: all prior users, credentials, configurations and data will be erased on apply.",
                        theme.warn,
                        1,
                        8,
                    );
                }
            }
            Page::Identity => {
                let hint_h = (cell_h * 2 + 30).max(66);
                let hint_rect = Rectangle::from_coords(
                    content.min.x,
                    content.max.y - hint_h,
                    content.max.x,
                    content.max.y,
                );
                w.panel(hint_rect, theme.card, theme.border, [theme.panel_radius; 4]);
                let hint = if self.state.reentry {
                    "Reinstall warning: applying erases prior users, credentials, configurations and data; type ERASE at step 9. Join imports an authority-issued endpoint/bundle instead of creating a CA."
                } else {
                    "Joining imports an authority-issued endpoint/bundle/URI instead of creating a new CA; create topologies generate fresh keys locally."
                };
                w.wrapped(
                    Rectangle::from_coords(
                        hint_rect.min.x + 8,
                        hint_rect.min.y + 6,
                        hint_rect.max.x - 8,
                        hint_rect.max.y - 4,
                    ),
                    hint,
                    if self.state.reentry { theme.warn } else { theme.muted },
                    1,
                    0,
                );
            }
            Page::UserNetwork => {
                let summary = self.state.check_connectivity_status_text();
                let rect = Rectangle::from_coords(
                    content.min.x,
                    content.max.y - strip_h,
                    content.max.x,
                    content.max.y,
                );
                w.fill(rect, theme.surface_bg);
                w.label_in_rect(rect, &format!("connectivity: {summary}"), theme.muted, 1, 4);
            }
            Page::Desktop => {
                let changes = self.state.changed_desktop_leaves();
                let rect = Rectangle::from_coords(
                    content.min.x,
                    content.max.y - strip_h,
                    content.max.x,
                    content.max.y,
                );
                w.label_in_rect(
                    rect,
                    &format!(
                        "schema leaves changed from defaults: {}{}",
                        changes.len(),
                        if changes.is_empty() {
                            String::new()
                        } else {
                            format!(
                                " — {}",
                                changes
                                    .iter()
                                    .map(|change| format!("{}={}", change.path, change.new_value))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        }
                    ),
                    theme.muted,
                    1,
                    2,
                );
                if let Some(error) = &self.state.desktop_edit_error {
                    let err_rect = Rectangle::from_coords(
                        content.min.x,
                        content.max.y - strip_h * 2,
                        content.max.x,
                        content.max.y - strip_h,
                    );
                    w.label_in_rect(
                        err_rect,
                        &format!("services.desktop: {error}"),
                        theme.warn,
                        1,
                        2,
                    );
                }
            }
            Page::Services => {
                let warnings = self.core.role_warnings();
                if !warnings.is_empty() {
                    let rect = Rectangle::from_coords(
                        content.min.x,
                        content.max.y - strip_h,
                        content.max.x,
                        content.max.y,
                    );
                    w.label_in_rect(
                        rect,
                        &format!("warnings: {}", warnings.join("; ")),
                        theme.warn,
                        1,
                        2,
                    );
                }
                let mesh = self.state.service_enabled("cpu").then_some(format!(
                    "cpusrv selected: guided mesh provisioning uses domain {} with {} topology",
                    self.state.domain,
                    self.state.topology.as_str()
                ));
                if let Some(mesh) = mesh {
                    let rect = Rectangle::from_coords(
                        content.min.x,
                        content.max.y - strip_h * 2,
                        content.max.x,
                        content.max.y - strip_h,
                    );
                    w.label_in_rect(rect, &mesh, theme.muted, 1, 2);
                }
            }
            Page::Packages => {
                let rect = Rectangle::from_coords(
                    content.min.x,
                    content.max.y - (cell_h + 10).max(24),
                    content.max.x,
                    content.max.y,
                );
                let fetch = format!(
                    "package source: {} — {}",
                    self.state.package_source_label(),
                    self.state.package_fetch_status
                );
                w.label_in_rect(rect, &fetch, theme.muted, 1, 2);
            }
            Page::AutoStart => {
                let apps = self.state.selected_autostart_apps();
                let rect = Rectangle::from_coords(
                    content.min.x,
                    content.max.y - (cell_h * 2 + 16).max(52),
                    content.max.x,
                    content.max.y,
                );
                let windows = self
                    .state
                    .startup_windows
                    .iter()
                    .map(|window| {
                        format!(
                            "{} workspace {} ({} entries total)",
                            window.label.clone().unwrap_or_else(|| window.command.clone()),
                            window.workspace,
                            self.state.startup_windows.len()
                        )
                    })
                    .collect::<Vec<_>>();
                let text = if apps.is_empty() {
                    "No auto-start apps selected. Positions opens the injected mock-rio editor seam."
                        .to_owned()
                } else {
                    format!(
                        "startupWindows: {}",
                        if windows.is_empty() { "none".to_owned() } else { windows.join(", ") }
                    )
                };
                w.label_in_rect(rect, &text, theme.muted, 1, 2);
            }
            Page::Review => {
                let summary = self.state.summary_lines(self.core);
                let left_controls_bottom = layout
                    .controls
                    .iter()
                    .filter(|entry| {
                        entry.rect.min.x == content.min.x
                            && !matches!(
                                entry.control,
                                Control::Button(ButtonId::Back | ButtonId::Next | ButtonId::Quit)
                            )
                    })
                    .map(|entry| entry.rect.max.y)
                    .max()
                    .unwrap_or(content.min.y);
                let summary_panel = Rectangle::from_coords(
                    content.min.x,
                    left_controls_bottom + 6,
                    content.min.x + (content.dx() * 42 / 100).max(280),
                    content.max.y,
                );
                w.panel(summary_panel, theme.card, theme.border, [theme.panel_radius; 4]);
                let mut y = summary_panel.min.y + 6;
                let chars_per_line = ((summary_panel.dx() - 18) / self.cell_w()).max(16) as usize;
                for line in summary {
                    let color = if line.starts_with("warning") { theme.warn } else { theme.text };
                    for wrapped in wrap_text(&line, chars_per_line) {
                        if y + cell_h > summary_panel.max.y - 4 {
                            break;
                        }
                        let row = Rectangle::from_coords(
                            summary_panel.min.x + 8,
                            y,
                            summary_panel.max.x - 4,
                            y + cell_h,
                        );
                        w.label_in_rect(row, &wrapped, color, 1, 0);
                        y += self.line_h();
                    }
                    y += 1;
                }
                if let Some(preview) = layout.preview_panel {
                    let half = (preview.dy() - 8) / 2;
                    let config_panel = Rectangle::from_coords(
                        preview.min.x,
                        preview.min.y,
                        preview.max.x,
                        preview.min.y + half,
                    );
                    let hardware_panel = Rectangle::from_coords(
                        preview.min.x,
                        preview.max.y - half,
                        preview.max.x,
                        preview.max.y,
                    );
                    self.paint_preview_panel(
                        w,
                        config_panel,
                        "configuration.nix (exact, no secrets)",
                        &self.preview,
                    );
                    self.paint_preview_panel(
                        w,
                        hardware_panel,
                        "hardware.nix (exact)",
                        &self.hardware_preview,
                    );
                }
            }
            Page::Commit => {
                let warning_h = cell_h + 28;
                let warning_rect = Rectangle::from_coords(
                    content.min.x,
                    content.min.y,
                    content.max.x,
                    content.min.y + warning_h,
                );
                w.control_panel(
                    warning_rect,
                    theme.danger_bg,
                    theme.warn,
                    [theme.control_radius; 4],
                );
                w.wrapped(
                    Rectangle::from_coords(
                        warning_rect.min.x + 8,
                        warning_rect.min.y + 4,
                        warning_rect.max.x - 8,
                        warning_rect.max.y - 4,
                    ),
                    "DESTRUCTIVE APPLY: validation/staging run first; then the entire NVRAM, old generations/configs, CA/server/user keys, PSKs, vaults, Wi-Fi credentials, CRLs, tickets, user data and service state are erased. gen-0000 recovery is preserved.",
                    theme.warn,
                    1,
                    0,
                );
                let mut y = warning_rect.max.y + 8;
                let validation = match &self.core.last_validation {
                    Ok(digest) => {
                        format!("validation: GREEN (digest {})", &digest[..24.min(digest.len())])
                    }
                    Err(error) => format!("validation: BLOCKED — {error}"),
                };
                let row = Rectangle::from_coords(content.min.x, y, content.max.x, y + cell_h);
                w.label_in_rect(
                    row,
                    &validation,
                    if self.core.last_validation.is_ok() { theme.ok } else { theme.warn },
                    1,
                    2,
                );
                y += cell_h + 4;
                let deps = match self.state.validate_dependencies(self.core) {
                    Ok(()) => "dependencies: GREEN".to_owned(),
                    Err(error) => format!("dependencies: BLOCKED — {error}"),
                };
                let row = Rectangle::from_coords(content.min.x, y, content.max.x, y + cell_h);
                w.label_in_rect(
                    row,
                    &deps,
                    if self.state.validate_dependencies(self.core).is_ok() {
                        theme.ok
                    } else {
                        theme.warn
                    },
                    1,
                    2,
                );
                y += cell_h + 4;
                let phase = match &self.apply_phase {
                    ApplyPhase::Idle => "apply phase: idle".to_owned(),
                    ApplyPhase::Validating => "apply phase: validating".to_owned(),
                    ApplyPhase::Staging => "apply phase: staging".to_owned(),
                    ApplyPhase::Applying => {
                        "apply phase: applying — writing packages and root; do not power off"
                            .to_owned()
                    }
                    ApplyPhase::Ready => "apply phase: staged/ready".to_owned(),
                    ApplyPhase::Failed(error) => format!("apply phase: FAILED — {error}"),
                };
                let row = Rectangle::from_coords(content.min.x, y, content.max.x, y + cell_h);
                w.label_in_rect(
                    row,
                    &phase,
                    if matches!(self.apply_phase, ApplyPhase::Failed(_)) {
                        theme.warn
                    } else {
                        theme.muted
                    },
                    1,
                    2,
                );
                y += cell_h + 4;
                let auth_line = if self.state.reentry {
                    "authorization: checkbox + typed ERASE (factory-reset authorization, not --yes)"
                } else {
                    "authorization: destructive checkbox required (factory-reset authorization, not --yes)"
                };
                let row = Rectangle::from_coords(content.min.x, y, content.max.x, y + cell_h);
                w.label_in_rect(row, auth_line, theme.muted, 1, 2);
                y += cell_h + 4;
                if let Some(error) = self.status.clone().or_else(|| self.state.first_field_error())
                {
                    let error_rect =
                        Rectangle::from_coords(content.min.x, y, content.max.x, y + cell_h * 3);
                    w.wrapped(error_rect, &format!("status: {error}"), theme.warn, 1, 2);
                }
            }
        }
    }

    fn paint_preview_panel(
        &self,
        w: &mut Widgets<'_>,
        rect: Rectangle,
        title: &str,
        lines: &[String],
    ) {
        let theme = w.theme;
        let cell_h = self.cell_h();
        let header_h = self.list_header_h();
        w.panel(rect, theme.card, theme.border, [theme.panel_radius; 4]);
        w.fill(
            Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, rect.min.y + header_h),
            theme.surface_bg,
        );
        w.label_in_rect(
            Rectangle::from_coords(
                rect.min.x + 4,
                rect.min.y,
                rect.max.x - 4,
                rect.min.y + header_h,
            ),
            title,
            theme.accent,
            1,
            0,
        );
        let line_step = self.line_h() + 1;
        let top = rect.min.y + header_h + 4;
        let visible_lines = ((rect.max.y - (cell_h + 4) - top) / line_step).max(1) as usize;
        let scroll = self.preview_scroll.min(lines.len().saturating_sub(visible_lines));
        for (row, line) in lines.iter().skip(scroll).take(visible_lines).enumerate() {
            let y = top + row as i32 * line_step;
            let line_rect = Rectangle::from_coords(rect.min.x + 4, y, rect.max.x - 4, y + cell_h);
            w.label_in_rect(line_rect, line, theme.text, 1, 0);
        }
        if lines.len() > visible_lines {
            let hint_h = (cell_h + 2).max(12);
            let hint = Rectangle::from_coords(
                rect.min.x + 4,
                rect.max.y - hint_h,
                rect.max.x - 4,
                rect.max.y - 1,
            );
            w.label_in_rect(
                hint,
                &format!(
                    "lines {}-{}/{} (wheel/Page scroll)",
                    scroll + 1,
                    (scroll + visible_lines).min(lines.len()),
                    lines.len()
                ),
                theme.muted,
                1,
                0,
            );
        }
    }

    fn paint_editor_canvas(&self, w: &mut Widgets<'_>, rect: Rectangle, canvas: &EditorCanvasView) {
        let theme = w.theme;
        let cw = canvas.width.max(1) as f32;
        let ch = canvas.height.max(1) as f32;
        let scale = (rect.dx() as f32 / cw).min(rect.dy() as f32 / ch);
        let draw_w = (cw * scale) as i32;
        let draw_h = (ch * scale) as i32;
        let origin_x = rect.min.x + ((rect.dx() - draw_w) / 2).max(0);
        let origin_y = rect.min.y + ((rect.dy() - draw_h) / 2).max(0);
        let canvas_rect =
            Rectangle::from_coords(origin_x, origin_y, origin_x + draw_w, origin_y + draw_h);
        w.panel(
            canvas_rect,
            theme.editor_canvas_bg,
            theme.accent,
            [theme.control_radius; 4],
        );
        for window in &canvas.windows {
            let x0 = origin_x + (window.x as f32 * scale) as i32;
            let y0 = origin_y + (window.y as f32 * scale) as i32;
            let ww = (window.width as f32 * scale).max(8.0) as i32;
            let wh = (window.height as f32 * scale).max(8.0) as i32;
            let wr = Rectangle::from_coords(
                x0,
                y0,
                (x0 + ww).min(canvas_rect.max.x),
                (y0 + wh).min(canvas_rect.max.y),
            );
            let bg = if window.focused { theme.accent } else { theme.editor_window_bg };
            let border = if window.focused { theme.ok } else { theme.border };
            let radius = theme.control_radius.min(ww.min(wh) as f32 / 2.0).max(0.0);
            w.panel(wr, bg, border, [radius; 4]);
            let label = format!("{}  ws{}", window.label, window.workspace);
            let fg = if window.focused { theme.on_accent } else { theme.editor_window_fg };
            w.label_in_rect(
                Rectangle::from_coords(wr.min.x + 2, wr.min.y + 2, wr.max.x - 2, wr.max.y - 2),
                &label,
                fg,
                1,
                0,
            );
        }
        if canvas.windows.is_empty() {
            w.label_in_rect(
                canvas_rect,
                "(no dummy windows; select auto-start apps first)",
                theme.muted,
                1,
                8,
            );
        }
    }

    /// Present the scene through a testable seam.
    pub fn present(
        &self,
        presenter: &mut dyn r9_gpui::ScenePresenter,
    ) -> Result<PresentedFrame, PresenterError> {
        presenter.resize(self.width as u32, self.height as u32)?;
        presenter.render(&self.build_scene())
    }

    /// Pure hit-testing over the current layout.
    pub fn hit_test(&self, x: i32, y: i32) -> Option<HitTarget> {
        let layout = self.compute_layout();
        if let Some(editor) = &layout.editor {
            if editor.save_rect.contains_point(x, y) {
                return Some(HitTarget::EditorSave);
            }
            if editor.cancel_rect.contains_point(x, y) {
                return Some(HitTarget::EditorCancel);
            }
            if editor.canvas.contains_point(x, y) {
                return Some(HitTarget::EditorCanvas);
            }
            return None;
        }
        if let Some(dialog) = &layout.dialog {
            if dialog.continue_rect.contains_point(x, y) {
                return Some(HitTarget::DialogContinue);
            }
            if dialog.cancel_rect.contains_point(x, y) {
                return Some(HitTarget::DialogCancel);
            }
            return None;
        }
        if let Some(bar) = &layout.scrollbar {
            if bar.thumb.contains_point(x, y) {
                return Some(HitTarget::ScrollbarThumb);
            }
            if bar.track.contains_point(x, y) {
                return Some(HitTarget::ScrollbarTrack);
            }
        }
        for (index, rect) in layout.steps.iter().enumerate() {
            if rect.contains_point(x, y) {
                return Some(HitTarget::Step(index));
            }
        }
        let in_content = layout.content.contains_point(x, y);
        if in_content {
            for list in &layout.lists {
                if let Some(bar) = &list.scrollbar {
                    if bar.thumb.contains_point(x, y) {
                        return Some(HitTarget::ListScrollbarThumb(list.id));
                    }
                    if bar.track.contains_point(x, y) {
                        return Some(HitTarget::ListScrollbarTrack(list.id));
                    }
                }
                for (row, rect) in &list.rows {
                    if rect.contains_point(x, y) {
                        return Some(HitTarget::ListRow(list.id, *row));
                    }
                }
            }
            for entry in &layout.controls[..layout.page_control_count] {
                if entry.rect.contains_point(x, y) {
                    return Some(HitTarget::Control(entry.control.clone()));
                }
            }
        }
        for entry in &layout.controls[layout.page_control_count..] {
            if entry.rect.contains_point(x, y) {
                return Some(HitTarget::Control(entry.control.clone()));
            }
        }
        None
    }

    /// Click at window-local coordinates.
    pub fn handle_click(&mut self, x: i32, y: i32) -> GuiAction {
        let target = self.hit_test(x, y);
        self.dispatch_click(target, x, y)
    }

    fn dispatch_click(&mut self, target: Option<HitTarget>, x: i32, y: i32) -> GuiAction {
        match target {
            Some(HitTarget::Step(index)) => {
                let page = Page::ALL[index.min(Page::ALL.len() - 1)];
                self.navigate_to_page(page)
            }
            Some(HitTarget::DialogContinue) => self.dialog_activate(true),
            Some(HitTarget::DialogCancel) => self.dialog_activate(false),
            Some(HitTarget::EditorSave) => self.editor_save(),
            Some(HitTarget::EditorCancel) => self.editor_cancel(),
            Some(HitTarget::ScrollbarThumb) => self.scrollbar_start_drag(y),
            Some(HitTarget::ScrollbarTrack) => self.scrollbar_track_page(y),
            Some(HitTarget::ListScrollbarThumb(list)) => self.list_scrollbar_start_drag(list, y),
            Some(HitTarget::ListScrollbarTrack(list)) => self.list_scrollbar_track_page(list, y),
            Some(HitTarget::EditorCanvas) => {
                let Some((cx, cy)) = self.editor_canvas_coords(x, y) else {
                    return GuiAction::None;
                };
                let result = {
                    let mut editor = self.editor.borrow_mut();
                    let Some(editor) = editor.as_mut() else { return GuiAction::None };
                    let down = editor.pointer_down(cx, cy);
                    let up = editor.pointer_up(cx, cy);
                    (down, up)
                };
                if !result.0.warnings.is_empty() || !result.1.warnings.is_empty() {
                    let mut warnings = result.0.warnings;
                    warnings.extend(result.1.warnings);
                    self.status = Some(warnings.join("; "));
                }
                if result.0.changed || result.1.changed {
                    GuiAction::Changed
                } else {
                    GuiAction::None
                }
            }
            Some(HitTarget::ListRow(list, row)) => {
                if let Some(focus) = self.controls_index(&Control::List(list)) {
                    self.focus = focus;
                }
                self.cursor = row;
                self.ensure_list_cursor_visible(list);
                self.activate_list_row(list, row)
            }
            Some(HitTarget::Control(control)) => {
                if let Some(focus) = self.controls_index(&control) {
                    self.focus = focus;
                }
                match &control {
                    Control::Field(field) => {
                        self.field_cursor = self.state.field_char_len(*field);
                        self.ensure_focus_visible();
                        GuiAction::Changed
                    }
                    Control::List(list) => {
                        self.cursor = self.cursor.min(self.list_row_count(*list).saturating_sub(1));
                        self.ensure_focus_visible();
                        GuiAction::Changed
                    }
                    _ => self.activate_control(control),
                }
            }
            None => GuiAction::None,
        }
    }

    /// The schema row currently being edited, if any.
    fn desktop_edit_row(&self) -> Option<usize> {
        let edit = self.state.desktop_edit.as_ref()?;
        self.state.desktop_controls().iter().position(|control| control.path == edit.path)
    }

    /// Commit a desktop text edit and leave edit mode (blur on outside click).
    fn finish_desktop_edit_on_blur(&mut self) -> GuiAction {
        if self.state.desktop_edit.is_none() {
            return GuiAction::None;
        }
        let before = self.core.desktop.settings.clone();
        match self.state.commit_desktop_edit(self.core) {
            Ok(()) => {
                self.refresh_view();
                self.status = Some("desktop setting updated".to_owned());
                self.preview_after_settings_change(before);
            }
            Err(error) => {
                // Keep the last valid value, but stop editing as the operator
                // clicked away from the field.
                self.state.cancel_desktop_edit();
                self.refresh_view();
                self.status = Some(format!("services.desktop: {error}"));
            }
        }
        GuiAction::Changed
    }

    /// Focus the schema list and place the keyboard caret at the end of `row`'s
    /// value.  If the row was stepped by the first click of a double-click, undo
    /// that step so editing starts from the value the operator clicked.
    fn desktop_double_click(&mut self, row: usize) -> GuiAction {
        let controls = self.state.desktop_controls();
        let Some(control) = controls.get(row) else { return GuiAction::None };
        let path = control.path.clone();
        if let Some(focus) = self.controls_index(&Control::List(ListId::Desktop)) {
            self.focus = focus;
        }
        self.cursor = row;
        self.desktop_cursor = row;
        self.ensure_list_cursor_visible(ListId::Desktop);
        if self.state.desktop_edit.is_none() {
            if let Some((origin_row, origin_value)) = self.desktop_click_origin.take()
                && origin_row == row
            {
                let before = self.core.desktop.settings.clone();
                if self.state.set_desktop_control_value(self.core, row, &origin_value).is_ok() {
                    self.preview_after_settings_change(before);
                }
            }
            self.state.begin_desktop_edit(&path);
            self.refresh_view();
        }
        self.desktop_click_origin = None;
        self.field_cursor =
            self.state.desktop_edit.as_ref().map(|edit| edit.text.chars().count()).unwrap_or(0);
        self.status = Some(format!("editing services.desktop.{path}"));
        GuiAction::Changed
    }

    /// Right-click on a schema row: step numbered values down (or cycle an enum
    /// backward); other rows are unchanged.
    fn desktop_right_click(&mut self, target: Option<HitTarget>) -> GuiAction {
        let Some(HitTarget::ListRow(ListId::Desktop, row)) = target else {
            return GuiAction::None;
        };
        let controls = self.state.desktop_controls();
        let Some(control) = controls.get(row) else { return GuiAction::None };
        let path = control.path.clone();
        if let Some(focus) = self.controls_index(&Control::List(ListId::Desktop)) {
            self.focus = focus;
        }
        self.cursor = row;
        self.desktop_cursor = row;
        self.ensure_list_cursor_visible(ListId::Desktop);
        let before = self.core.desktop.settings.clone();
        match self.state.adjust_desktop_control(self.core, row, -1) {
            Ok(()) => {
                if self.core.desktop.settings != before {
                    self.status = Some(format!("desktop setting updated: {path} -1"));
                    self.preview_after_settings_change(before);
                } else {
                    self.status = Some(format!("services.desktop.{path} is not a numbered value"));
                }
            }
            Err(error) => self.status = Some(format!("services.desktop: {error}")),
        }
        self.refresh_view();
        GuiAction::Changed
    }

    fn editor_canvas_coords(&self, x: i32, y: i32) -> Option<(i64, i64)> {
        let layout = self.compute_layout();
        let editor_layout = layout.editor.as_ref()?;
        let editor = self.editor.borrow();
        let editor = editor.as_ref()?;
        let canvas = editor.canvas();
        let rect = editor_layout.canvas;
        let scale = (rect.dx() as f32 / canvas.width.max(1) as f32)
            .min(rect.dy() as f32 / canvas.height.max(1) as f32);
        let draw_w = (canvas.width.max(1) as f32 * scale) as i32;
        let draw_h = (canvas.height.max(1) as f32 * scale) as i32;
        let ox = rect.min.x + ((rect.dx() - draw_w) / 2).max(0);
        let oy = rect.min.y + ((rect.dy() - draw_h) / 2).max(0);
        let cx = ((x - ox) as f32 / scale) as i64;
        let cy = ((y - oy) as f32 / scale) as i64;
        Some((cx.clamp(0, canvas.width), cy.clamp(0, canvas.height)))
    }

    fn scrollbar_start_drag(&mut self, y: i32) -> GuiAction {
        let layout = self.compute_layout();
        let Some(bar) = layout.scrollbar else { return GuiAction::None };
        self.scroll_drag = true;
        self.scroll_drag_grab = (y - bar.thumb.min.y).clamp(0, bar.thumb.dy().max(1));
        GuiAction::None
    }

    fn scrollbar_track_page(&mut self, y: i32) -> GuiAction {
        let layout = self.compute_layout();
        let Some(bar) = layout.scrollbar else { return GuiAction::None };
        let page = layout.content.dy().max(1);
        let direction = if y < bar.thumb.min.y { -1 } else { 1 };
        self.set_page_scroll(self.page_scroll + direction * page)
    }

    fn drag_scrollbar(&mut self, y: i32) -> GuiAction {
        let layout = self.compute_layout();
        let Some(bar) = layout.scrollbar else { return GuiAction::None };
        let track = bar.track;
        let thumb_h = bar.thumb.dy();
        let travel = (track.dy() - thumb_h).max(0);
        let thumb_y = (y - self.scroll_drag_grab).clamp(track.min.y, track.max.y - thumb_h);
        let scroll = if travel > 0 {
            ((i64::from(thumb_y - track.min.y) * i64::from(layout.max_scroll)) / i64::from(travel))
                as i32
        } else {
            0
        };
        self.set_page_scroll(scroll)
    }

    fn list_scrollbar_start_drag(&mut self, list: ListId, y: i32) -> GuiAction {
        let layout = self.compute_layout();
        let Some(entry) = layout.lists.iter().find(|entry| entry.id == list) else {
            return GuiAction::None;
        };
        let Some(bar) = entry.scrollbar else { return GuiAction::None };
        self.list_scroll_drag =
            Some((list, (y - bar.thumb.min.y).clamp(0, bar.thumb.dy().max(1))));
        GuiAction::None
    }

    fn list_scrollbar_track_page(&mut self, list: ListId, y: i32) -> GuiAction {
        let layout = self.compute_layout();
        let Some(entry) = layout.lists.iter().find(|entry| entry.id == list) else {
            return GuiAction::None;
        };
        let Some(bar) = entry.scrollbar else { return GuiAction::None };
        let page = entry.rows.len().max(1) as i32;
        let direction = if y < bar.thumb.min.y { -1 } else { 1 };
        let current = self.list_scroll.get(&list).copied().unwrap_or(0).min(entry.max_scroll);
        let next = (current as i32 + direction * page)
            .clamp(0, entry.max_scroll.min(i32::MAX as usize) as i32)
            as usize;
        if next != current {
            self.list_scroll.insert(list, next);
            GuiAction::Changed
        } else {
            GuiAction::None
        }
    }

    fn drag_list_scrollbar(&mut self, list: ListId, grab: i32, y: i32) -> GuiAction {
        let layout = self.compute_layout();
        let Some(entry) = layout.lists.iter().find(|entry| entry.id == list) else {
            return GuiAction::None;
        };
        let Some(bar) = entry.scrollbar else { return GuiAction::None };
        let track = bar.track;
        let thumb_h = bar.thumb.dy();
        let travel = (track.dy() - thumb_h).max(0);
        let thumb_y = (y - grab).clamp(track.min.y, track.max.y - thumb_h);
        let scroll = if travel > 0 {
            ((i64::from(thumb_y - track.min.y) * entry.max_scroll as i64)
                / i64::from(travel)) as usize
        } else {
            0
        };
        let current = self.list_scroll.get(&list).copied().unwrap_or(0);
        if scroll != current {
            self.list_scroll.insert(list, scroll.min(entry.max_scroll));
            GuiAction::Changed
        } else {
            GuiAction::None
        }
    }

    pub fn handle_mouse_down(&mut self, event: &MouseDownEvent) -> GuiAction {
        let x = event.position.x.0.round() as i32;
        let y = event.position.y.0.round() as i32;
        if event.button == MouseButton::Left
            && let Some(HitTarget::EditorCanvas) = self.hit_test(x, y)
        {
            if let Some((cx, cy)) = self.editor_canvas_coords(x, y) {
                self.editor_drag = true;
                let result = {
                    let mut editor = self.editor.borrow_mut();
                    editor.as_mut().map(|editor| editor.pointer_down(cx, cy))
                };
                if let Some(result) = result {
                    if !result.warnings.is_empty() {
                        self.status = Some(result.warnings.join("; "));
                    }
                    return if result.changed { GuiAction::Changed } else { GuiAction::None };
                }
            }
            return GuiAction::None;
        }
        let target = self.hit_test(x, y);
        let editing = self.page() == Page::Desktop && self.state.desktop_edit.is_some();
        let editing_row = if editing { self.desktop_edit_row() } else { None };
        let same_edit_row = editing
            && matches!(
                target,
                Some(HitTarget::ListRow(ListId::Desktop, row)) if Some(row) == editing_row
            );
        let desktop_row = match target {
            Some(HitTarget::ListRow(ListId::Desktop, row)) => Some(row),
            _ => None,
        };
        let mut blur_action = GuiAction::None;
        if editing && !(event.button == MouseButton::Left && same_edit_row) {
            blur_action = self.finish_desktop_edit_on_blur();
        }
        let click_action = match event.button {
            MouseButton::Left => {
                if let Some(row) = desktop_row {
                    if event.click_count >= 2 {
                        self.desktop_double_click(row)
                    } else {
                        let before_value = self
                            .state
                            .desktop_controls()
                            .get(row)
                            .map(|control| control.value.clone());
                        let action = self.dispatch_click(target, x, y);
                        if self.state.desktop_edit.is_none() {
                            let after_value = self
                                .state
                                .desktop_controls()
                                .get(row)
                                .map(|control| control.value.clone());
                            self.desktop_click_origin = if before_value != after_value {
                                before_value.map(|value| (row, value))
                            } else {
                                None
                            };
                        } else {
                            self.desktop_click_origin = None;
                        }
                        action
                    }
                } else {
                    self.desktop_click_origin = None;
                    self.dispatch_click(target, x, y)
                }
            }
            MouseButton::Right => {
                self.desktop_click_origin = None;
                if same_edit_row {
                    // The blur above committed the field; stop editing without
                    // also stepping the value on the same right-click.
                    GuiAction::None
                } else {
                    self.desktop_right_click(target)
                }
            }
            _ => {
                self.desktop_click_origin = None;
                GuiAction::None
            }
        };
        if click_action != GuiAction::None { click_action } else { blur_action }
    }

    pub fn handle_mouse_move(&mut self, event: &MouseMoveEvent) -> GuiAction {
        if let Some((list, grab)) = self.list_scroll_drag {
            let y = event.position.y.0.round() as i32;
            return self.drag_list_scrollbar(list, grab, y);
        }
        if self.scroll_drag {
            let y = event.position.y.0.round() as i32;
            return self.drag_scrollbar(y);
        }
        if !self.editor_drag {
            return GuiAction::None;
        }
        let x = event.position.x.0.round() as i32;
        let y = event.position.y.0.round() as i32;
        let Some((cx, cy)) = self.editor_canvas_coords(x, y) else {
            return GuiAction::None;
        };
        let result = {
            let mut editor = self.editor.borrow_mut();
            editor.as_mut().map(|editor| editor.pointer_move(cx, cy))
        };
        if let Some(result) = result {
            if !result.warnings.is_empty() {
                self.status = Some(result.warnings.join("; "));
            }
            return if result.changed { GuiAction::Changed } else { GuiAction::None };
        }
        GuiAction::None
    }

    pub fn handle_mouse_up(&mut self, event: &MouseUpEvent) -> GuiAction {
        if self.list_scroll_drag.take().is_some() {
            return GuiAction::None;
        }
        if self.scroll_drag {
            self.scroll_drag = false;
            return GuiAction::None;
        }
        if !self.editor_drag {
            return GuiAction::None;
        }
        self.editor_drag = false;
        let x = event.position.x.0.round() as i32;
        let y = event.position.y.0.round() as i32;
        let Some((cx, cy)) = self.editor_canvas_coords(x, y) else {
            return GuiAction::None;
        };
        let result = {
            let mut editor = self.editor.borrow_mut();
            editor.as_mut().map(|editor| editor.pointer_up(cx, cy))
        };
        if let Some(result) = result {
            return if result.changed { GuiAction::Changed } else { GuiAction::None };
        }
        GuiAction::None
    }

    fn scroll_list_by(&mut self, list: ListId, delta: i32) -> Option<GuiAction> {
        let count = self.list_row_count(list);
        let visible = count.min(self.max_rows_for_list(list));
        if visible == 0 {
            return None;
        }
        let max_start = count.saturating_sub(visible);
        if max_start == 0 {
            return None;
        }
        let current = self.list_scroll.get(&list).copied().unwrap_or(0).min(max_start);
        let next = (current as i32 - delta).clamp(0, max_start as i32) as usize;
        if next != current {
            self.list_scroll.insert(list, next);
            Some(GuiAction::Changed)
        } else {
            Some(GuiAction::None)
        }
    }

    pub fn handle_scroll(&mut self, lines: f32) -> GuiAction {
        let delta = lines.round() as i32;
        if self.page() == Page::Review {
            let max = self.preview.len().max(self.hardware_preview.len()).saturating_sub(1);
            let next = (self.preview_scroll as i32 - delta).clamp(0, max as i32) as usize;
            if next != self.preview_scroll {
                self.preview_scroll = next;
                return GuiAction::Changed;
            }
            return GuiAction::None;
        }
        if let Some(Control::List(list)) = self.focused_control()
            && let Some(action) = self.scroll_list_by(list, delta)
        {
            return action;
        }
        let next = (self.page_scroll - delta * 18).max(0);
        self.set_page_scroll(next)
    }

    pub fn handle_scroll_at(&mut self, lines: f32, x: i32, y: i32) -> GuiAction {
        let delta = lines.round() as i32;
        let hovered = self
            .compute_layout()
            .lists
            .iter()
            .find(|entry| entry.max_scroll > 0 && entry.rect.contains_point(x, y))
            .map(|entry| entry.id);
        if let Some(list) = hovered
            && let Some(action) = self.scroll_list_by(list, delta)
        {
            return action;
        }
        self.handle_scroll(lines)
    }

    /// Feed one translated platform event (keyboard, pointer, wheel).
    pub fn handle_platform_event(&mut self, event: &PlatformEvent) -> GuiAction {
        match event {
            PlatformEvent::KeyDown(key) => self.handle_key(key),
            PlatformEvent::MouseDown(mouse) => self.handle_mouse_down(mouse),
            PlatformEvent::MouseMove(mouse) => self.handle_mouse_move(mouse),
            PlatformEvent::MouseUp(mouse) => self.handle_mouse_up(mouse),
            PlatformEvent::ScrollWheel(wheel) => {
                let lines = match wheel.delta {
                    ScrollDelta::Lines { y, .. } => y,
                    ScrollDelta::Pixels { y, .. } => y / 12.0,
                };
                let x = wheel.position.x.0.round() as i32;
                let y = wheel.position.y.0.round() as i32;
                self.handle_scroll_at(lines, x, y)
            }
            _ => GuiAction::None,
        }
    }

    /// Convenience for host tests: translate a raw 49-byte mouse packet
    /// through `r9-gpui`'s `EventLoop` and dispatch every resulting event.
    pub fn handle_mouse_packet(
        &mut self,
        input: &mut EventLoop,
        packet: r9_draw::input::MouseEvent,
    ) -> Vec<GuiAction> {
        input.push_mouse(packet).iter().map(|event| self.handle_platform_event(event)).collect()
    }
}

fn key_text(event: &KeyDownEvent) -> Option<String> {
    if let Some(text) = &event.text {
        let filtered: String = text.chars().filter(|ch| !ch.is_control()).collect();
        if !filtered.is_empty() {
            return Some(filtered);
        }
    }
    if let Some(text) = &event.keystroke.key_char {
        let filtered: String = text.chars().filter(|ch| !ch.is_control()).collect();
        if !filtered.is_empty() {
            return Some(filtered);
        }
    }
    let key = event.keystroke.key.as_str();
    if key == "space" {
        return Some(" ".to_owned());
    }
    if key.chars().count() == 1 {
        let ch = key.chars().next().unwrap();
        if !ch.is_control() {
            return Some(if event.keystroke.modifiers.shift {
                ch.to_ascii_uppercase().to_string()
            } else {
                ch.to_string()
            });
        }
    }
    None
}

fn rectangle_contains(rect: Rectangle, x: i32, y: i32) -> bool {
    x >= rect.min.x && x < rect.max.x && y >= rect.min.y && y < rect.max.y
}

trait RectContainsPoint {
    fn contains_point(&self, x: i32, y: i32) -> bool;
}

impl RectContainsPoint for Rectangle {
    fn contains_point(&self, x: i32, y: i32) -> bool {
        rectangle_contains(*self, x, y)
    }
}

/// Compute the badge from the wizard's domain and root key.
pub fn sas_for(core: &WizardCore) -> SasFingerprint {
    let root = decode_hex_32(core.root_ca_pub_hex.as_deref().unwrap_or(""));
    let mut node = [0u8; 32];
    let digest = r9_gpui_hash(core.sysname.as_bytes(), b"r9 installer sas node");
    node.copy_from_slice(&digest);
    compute_sas_fingerprint(&core.domain, &root, &node, &node)
}

fn decode_hex_32(text: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    let digits: Vec<u8> = text
        .bytes()
        .filter_map(|byte| match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        })
        .collect();
    for (index, pair) in digits.chunks(2).take(32).enumerate() {
        if pair.len() == 2 {
            out[index] = (pair[0] << 4) | pair[1];
        }
    }
    out
}

/// Draw the desktop-edit caret at `cursor` (between characters) so the
/// keyboard cursor is visible in the edited row.
fn desktop_edit_display_text(text: &str, cursor: usize) -> String {
    let mut out = String::with_capacity(text.len() + 1);
    let chars: Vec<char> = text.chars().collect();
    let at = cursor.min(chars.len());
    for (index, ch) in chars.into_iter().enumerate() {
        if index == at {
            out.push('_');
        }
        out.push(ch);
    }
    if at == text.chars().count() {
        out.push('_');
    }
    out
}

fn r9_gpui_hash(parts: &[u8], domain: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut hash = 2166136261u32;
    for byte in parts.iter().chain(domain.iter()) {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    for (index, slot) in out.iter_mut().enumerate() {
        hash ^= index as u32;
        hash = hash.wrapping_mul(16777619);
        *slot = (hash >> 24) as u8;
    }
    out
}

enum GuiInput {
    Key(r9_draw::input::KeyEvent),
    Mouse(r9_draw::input::MouseEvent),
    Closed,
}

fn gui_action(_view: &mut InstGui<'_>, action: GuiAction) -> Result<Option<GuiOutcome>, String> {
    match action {
        GuiAction::Quit => Ok(Some(GuiOutcome::Quit)),
        GuiAction::Commit | GuiAction::Changed | GuiAction::None => Ok(None),
    }
}

/// Ask rio to reload after a best-effort preview write or restore.
fn flush_preview_reload(view: &mut InstGui<'_>, window: &std::rc::Rc<r9_gpui::R9Window>) {
    if view.take_preview_reload() {
        let _ = window.reload_config();
    }
}

/// Stage the confirmed configuration, paint an applying status, run the
/// destructive apply callback while the window stays open, and paint any
/// error back onto the confirmation page.  Returns `true` when the apply
/// completed and the wizard may close.
fn commit_and_apply<F>(
    view: &mut InstGui<'_>,
    window: &std::rc::Rc<r9_gpui::R9Window>,
    apply: &mut F,
) -> Result<bool, String>
where
    F: FnMut(&mut WizardCore) -> Result<(), String>,
{
    // Stage before applying so a validation/staging error is painted on the
    // confirmation page instead of vanishing with the window.
    if let Err(error) = view.stage_validated_config() {
        view.report_apply_error(error);
        return Ok(false);
    }
    view.set_apply_phase(ApplyPhase::Applying);
    view.set_status("applying factory reset — writing packages and root; do not power off");
    window.draw(&view.build_scene()).map_err(|err| err.to_string())?;
    window.request_present();
    match apply(view.core_mut()) {
        Ok(()) => {
            view.set_apply_phase(ApplyPhase::Ready);
            view.set_status("factory reset applied; rebooting into the new generation");
            let _ = window.draw(&view.build_scene());
            window.request_present();
            Ok(true)
        }
        Err(error) => {
            view.report_apply_error(format!("apply failed: {error}"));
            let _ = window.draw(&view.build_scene());
            window.request_present();
            Ok(false)
        }
    }
}

/// Run the graphical wizard, or report that the display is absent.
pub fn run_gui(core: &mut WizardCore) -> Result<GuiOutcome, String> {
    run_gui_with_apply(core, |_| Ok(()))
}

/// [`run_gui`] with the destructive apply performed while the window is
/// still open, so progress and failures are visible in the GUI.
pub fn run_gui_with_apply<F>(core: &mut WizardCore, mut apply: F) -> Result<GuiOutcome, String>
where
    F: FnMut(&mut WizardCore) -> Result<(), String>,
{
    if !display_available() {
        return Err(GUI_UNAVAILABLE.to_owned());
    }
    let platform = R9Platform::new("r9-inst").map_err(|err| format!("#G init failed: {err}"))?;
    // The wizard fills its rio window: Display::connect attached /dev/winname,
    // so primary_display() is the window's inner screen, not the framebuffer.
    let bounds = platform.primary_display().bounds();
    let width = (bounds.size.width.0.round() as i32).max(320);
    let height = (bounds.size.height.0.round() as i32).max(240);
    let window = platform
        .open_window(WindowOptions::new("Plan r9 installer", width as u32, height as u32))
        .map_err(|err| format!("open installer window: {err}"))?;
    let cons = std::fs::File::open("/dev/cons").map_err(|err| format!("open /dev/cons: {err}"))?;
    let _raw = crate::tui::enter_raw_console();
    let (tx, rx) = std::sync::mpsc::channel::<GuiInput>();
    let key_tx = tx.clone();
    std::thread::Builder::new()
        .name("inst-keys".into())
        .spawn(move || {
            let mut keyboard = r9_draw::input::Keyboardctl::with_transport(cons);
            loop {
                match keyboard.read_key() {
                    Ok(key) => {
                        if key_tx.send(GuiInput::Key(key)).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = key_tx.send(GuiInput::Closed);
                        break;
                    }
                }
            }
        })
        .map_err(|err| format!("spawn keyboard reader: {err}"))?;
    if let Ok(mouse_file) = std::fs::File::open("/dev/mouse") {
        let mouse_tx = tx.clone();
        let _ = std::thread::Builder::new().name("inst-mouse".into()).spawn(move || {
            let mut mouse = r9_draw::input::Mousectl::with_transport(mouse_file);
            while let Ok(packet) = mouse.read() {
                if mouse_tx.send(GuiInput::Mouse(packet)).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    let mut input = EventLoop::new();
    let mut view = InstGui::new(core, width, height);
    view.set_network_integration(Box::new(crate::net_bridge::LiveNetworkIntegration::new()));
    view.configure_preview(preview::DEFAULT_PREVIEW_PATH, preview::DEFAULT_SOURCE_PATH);
    let _ = view.write_preview();
    flush_preview_reload(&mut view, &window);
    let mut dirty = true;
    loop {
        if dirty {
            window.draw(&view.build_scene()).map_err(|err| err.to_string())?;
            window.request_present();
            dirty = false;
        }
        let event = rx.recv().map_err(|_| "input closed".to_owned())?;
        match event {
            GuiInput::Key(key) => {
                if let PlatformEvent::KeyDown(event) = input.push_key(key) {
                    let action = view.handle_key(&event);
                    if action != GuiAction::None {
                        dirty = true;
                    }
                    flush_preview_reload(&mut view, &window);
                    if let Some(outcome) = gui_action(&mut view, action)? {
                        if outcome == GuiOutcome::Quit {
                            let _ = view.restore_preview();
                            flush_preview_reload(&mut view, &window);
                        }
                        return Ok(outcome);
                    }
                    if action == GuiAction::Commit {
                        if commit_and_apply(&mut view, &window, &mut apply)? {
                            return Ok(GuiOutcome::Committed);
                        }
                        dirty = true;
                    }
                }
            }
            GuiInput::Mouse(packet) => {
                if packet.resized {
                    // rio reallocated the window image on a resize or move:
                    // reattach and refit the scene to the new content size.
                    if let Some((w, h)) = window.reattach().map_err(|err| err.to_string())? {
                        view.resize(w, h);
                    }
                    dirty = true;
                    continue;
                }
                for event in window.handle_mouse(packet) {
                    let action = view.handle_platform_event(&event);
                    if action != GuiAction::None {
                        dirty = true;
                    }
                    flush_preview_reload(&mut view, &window);
                    if let Some(outcome) = gui_action(&mut view, action)? {
                        if outcome == GuiOutcome::Quit {
                            let _ = view.restore_preview();
                            flush_preview_reload(&mut view, &window);
                        }
                        return Ok(outcome);
                    }
                    if action == GuiAction::Commit {
                        if commit_and_apply(&mut view, &window, &mut apply)? {
                            return Ok(GuiOutcome::Committed);
                        }
                        dirty = true;
                    }
                }
            }
            GuiInput::Closed => return Err("read /dev/cons: closed".to_owned()),
        }
    }
}

use r9_gpui::R9Platform;
