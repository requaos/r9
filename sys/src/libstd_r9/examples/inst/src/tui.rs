#![forbid(unsafe_code)]

//! `/dev/cons` TUI frontend for the installer.
//!
//! The screen is rendered on any [`ConsoleIo`], so the whole wizard is tested
//! without a terminal.  The live console holds `/dev/consctl` open with
//! `rawon`; dropping [`RawConsGuard`] always writes `rawoff` again.  No
//! termios, `ioctl`, or libc is involved.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use r9_nixcfg::r9_desktop_config::{RawDesktopSettings, StartupWindow};

use crate::widget::editor::{
    EditorKey, PositionsEditor, PositionsEditorFactory, UnavailablePositionsEditor,
};
use crate::widget::flow::{
    ApplyPhase, CascadeOutcome, DesktopControlKind, FieldBackup, FieldId, FlowState, NetworkProbe,
    NetworkSnapshot, PackageSource, Page, StubNetworkProbe, welcome_lines,
};
use crate::wizard::{GIB, TopologyChoice, WizardCore};

pub const PLAN9_RUNE_BASE: u32 = 0xF000;
pub const RUNE_UP: char = '\u{F00E}';
pub const RUNE_DOWN: char = '\u{F00F}';
pub const RUNE_LEFT: char = '\u{F011}';
pub const RUNE_RIGHT: char = '\u{F012}';
pub const RUNE_ALT_DOWN: char = '\u{F080}';

/// The console surface the loop draws on and reads from.
pub trait ConsoleIo {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String>;
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), String>;
}

/// A live `/dev/cons` handle.
pub struct FileConsole {
    file: File,
}

impl FileConsole {
    pub fn open() -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/cons")
            .map_err(|e| format!("open /dev/cons: {e}"))?;
        Ok(Self { file })
    }
}

impl ConsoleIo for FileConsole {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        self.file.read(buf).map_err(|e| format!("read /dev/cons: {e}"))
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.file.write_all(bytes).map_err(|e| format!("write /dev/cons: {e}"))
    }
}

/// Holds `/dev/consctl` with `rawon` until dropped, then restores `rawoff`.
pub struct RawConsGuard<W: Write> {
    ctl: Option<W>,
}

impl<W: Write> RawConsGuard<W> {
    pub fn enter(mut ctl: W) -> std::io::Result<Self> {
        ctl.write_all(b"rawon")?;
        ctl.flush()?;
        Ok(Self { ctl: Some(ctl) })
    }

    pub fn inactive() -> Self {
        Self { ctl: None }
    }

    pub fn is_active(&self) -> bool {
        self.ctl.is_some()
    }
}

impl<W: Write> Drop for RawConsGuard<W> {
    fn drop(&mut self) {
        if let Some(ref mut ctl) = self.ctl {
            let _ = ctl.write_all(b"rawoff");
            let _ = ctl.flush();
        }
    }
}

/// Opens `/dev/consctl` when present; serial consoles without it stay cooked.
pub fn enter_raw_console() -> RawConsGuard<File> {
    match OpenOptions::new().write(true).open("/dev/consctl") {
        Ok(ctl) => match RawConsGuard::enter(ctl) {
            Ok(guard) => guard,
            Err(_) => RawConsGuard::inactive(),
        },
        Err(_) => RawConsGuard::inactive(),
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Enter,
    Space,
    Tab,
    Backtab,
    Backspace,
    Esc,
    Quit,
    Char(char),
}

/// Incremental UTF-8 + Plan 9 arrow-rune + ANSI CSI decoder.
#[derive(Clone, Debug, Default)]
pub struct KeyDecoder {
    pending: Vec<u8>,
}

impl KeyDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<Key> {
        self.pending.extend_from_slice(bytes);
        let mut keys = Vec::new();
        while let Some(&first) = self.pending.first() {
            if first == 0x1b {
                if self.pending.len() == 1 {
                    break;
                }
                if self.pending.get(1) == Some(&b'[') {
                    if self.pending.len() < 3 {
                        break;
                    }
                    let final_byte = self.pending[2];
                    self.pending.drain(..3);
                    keys.push(match final_byte {
                        b'A' => Key::Up,
                        b'B' => Key::Down,
                        b'C' => Key::Right,
                        b'D' => Key::Left,
                        b'H' => Key::Home,
                        b'F' => Key::End,
                        b'Z' => Key::Backtab,
                        _ => Key::Esc,
                    });
                    continue;
                }
                self.pending.remove(0);
                keys.push(Key::Esc);
                continue;
            }
            let width = utf8_width(first);
            if width == 0 {
                self.pending.remove(0);
                keys.push(Key::Char('\u{FFFD}'));
                continue;
            }
            if self.pending.len() < width {
                break;
            }
            let decoded =
                std::str::from_utf8(&self.pending[..width]).ok().and_then(|s| s.chars().next());
            match decoded {
                Some(ch) => {
                    self.pending.drain(..width);
                    if let Some(key) = control_key(ch) {
                        keys.push(key);
                    }
                }
                None => {
                    self.pending.remove(0);
                    keys.push(Key::Char('\u{FFFD}'));
                }
            }
        }
        keys
    }

    /// Emit a held lone `ESC` at end of input.
    pub fn finish(&mut self) -> Vec<Key> {
        if self.pending.first() == Some(&0x1b) {
            self.pending.remove(0);
            return vec![Key::Esc];
        }
        Vec::new()
    }
}

fn utf8_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first & 0xE0 == 0xC0 {
        2
    } else if first & 0xF0 == 0xE0 {
        3
    } else if first & 0xF8 == 0xF0 {
        4
    } else {
        0
    }
}

fn control_key(ch: char) -> Option<Key> {
    match ch {
        '\r' | '\n' => Some(Key::Enter),
        ' ' => Some(Key::Space),
        '\t' => Some(Key::Tab),
        '\x08' | '\x7f' => Some(Key::Backspace),
        '\x03' => Some(Key::Quit),
        RUNE_UP => Some(Key::Up),
        RUNE_DOWN | RUNE_ALT_DOWN => Some(Key::Down),
        RUNE_LEFT => Some(Key::Left),
        RUNE_RIGHT => Some(Key::Right),
        '\u{F00D}' => Some(Key::Home),
        '\u{F013}' => Some(Key::End),
        ch if (PLAN9_RUNE_BASE..=0xF8FF).contains(&(ch as u32)) => None,
        ch => Some(Key::Char(ch)),
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TuiOutcome {
    Committed,
    Quit,
}

/// Injectable seams for the TUI fallback.
pub struct TuiOptions {
    pub reentry: bool,
    pub positions_factory: Option<PositionsEditorFactory>,
    pub network_probe: Option<Box<dyn NetworkProbe>>,
}

impl Default for TuiOptions {
    fn default() -> Self {
        Self { reentry: false, positions_factory: None, network_probe: None }
    }
}

impl TuiOptions {
    pub fn with_reentry(mut self, reentry: bool) -> Self {
        self.reentry = reentry;
        self
    }

    pub fn with_positions_factory(mut self, factory: PositionsEditorFactory) -> Self {
        self.positions_factory = Some(factory);
        self
    }

    pub fn with_network_probe(mut self, probe: Box<dyn NetworkProbe>) -> Self {
        self.network_probe = Some(probe);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RowAction {
    Field(FieldId),
    CycleTopology,
    CycleJoinMethod,
    CycleUnlock,
    SelectNic(usize),
    ToggleDhcp,
    ToggleIpv6,
    ToggleStatic,
    WifiScan,
    SelectWifi(usize),
    CycleWifiSecurity,
    CheckConnectivity,
    DesktopControl(usize),
    RioControl(usize),
    Service(usize),
    PackageSource,
    Package(usize),
    Autostart(usize),
    Positions,
    Disk(usize),
    ToggleEphemeral,
    ResetDesktop,
    Continue,
    ConfirmAck,
    Apply,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    label: String,
    action: RowAction,
}

struct InputState {
    target: InputTarget,
    cursor: usize,
    original: InputOriginal,
}

enum InputTarget {
    Field(FieldId),
    Desktop(String),
}

enum InputOriginal {
    Field(FieldBackup),
    Desktop(RawDesktopSettings),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum DialogFocus {
    Continue,
    Cancel,
}

fn rows_for(core: &WizardCore, state: &FlowState, page: Page) -> Vec<Row> {
    let mut rows = Vec::new();
    match page {
        Page::Welcome => {}
        Page::Identity => {
            rows.push(Row {
                label: field_line(state, FieldId::Sysname, "hostname"),
                action: RowAction::Field(FieldId::Sysname),
            });
            rows.push(Row {
                label: field_line(state, FieldId::Domain, "domain"),
                action: RowAction::Field(FieldId::Domain),
            });
            rows.push(Row {
                label: format!(
                    "topology       : (*) {} [{}]  ([Space] cycles)",
                    FlowState::topology_label(state.topology),
                    state.topology.as_str()
                ),
                action: RowAction::CycleTopology,
            });
            if state.topology == TopologyChoice::JoinExistingDomain {
                rows.push(Row {
                    label: field_line(state, FieldId::Endpoint, "endpoint"),
                    action: RowAction::Field(FieldId::Endpoint),
                });
                rows.push(Row {
                    label: format!(
                        "enrollment     : (*) {}  ([Space] cycles)",
                        state.join_method.as_str()
                    ),
                    action: RowAction::CycleJoinMethod,
                });
                if state.join_method == r9_nixcfg::schema::EnrollmentMethod::OfflineBundle {
                    rows.push(Row {
                        label: field_line(state, FieldId::BundlePath, "bundle/URI"),
                        action: RowAction::Field(FieldId::BundlePath),
                    });
                }
            }
            rows.push(Row {
                label: format!(
                    "unlock policy  : (*) {}  ([Space] cycles)",
                    state.unlock_policy.as_str()
                ),
                action: RowAction::CycleUnlock,
            });
            if state.reentry {
                rows.push(Row {
                    label: "reinstall warning: applying erases prior users, credentials, configs and data; type ERASE at step 9"
                        .to_owned(),
                    action: RowAction::Continue,
                });
            }
        }
        Page::UserNetwork => {
            rows.push(Row {
                label: field_line(state, FieldId::Username, "username"),
                action: RowAction::Field(FieldId::Username),
            });
            rows.push(Row {
                label: field_line(state, FieldId::Password, "password"),
                action: RowAction::Field(FieldId::Password),
            });
            rows.push(Row {
                label: field_line(state, FieldId::PasswordConfirm, "confirm password"),
                action: RowAction::Field(FieldId::PasswordConfirm),
            });
            rows.push(Row {
                label: field_line(state, FieldId::Uid, "UID"),
                action: RowAction::Field(FieldId::Uid),
            });
            for (index, nic) in state.nics.iter().enumerate() {
                let kind = if nic.wireless { "wireless" } else { "wired" };
                let link = if nic.link_up { "link up" } else { "no link" };
                rows.push(Row {
                    label: format!(
                        "{} [{}] {} {} {}{}",
                        if state.selected_nic == index { "(*)" } else { "( )" },
                        kind,
                        nic.name,
                        link,
                        nic.mac,
                        if state.selected_nic == index { "  [selected]" } else { "" }
                    ),
                    action: RowAction::SelectNic(index),
                });
            }
            let nic_name = state.active_nic().map(|nic| nic.name.as_str()).unwrap_or("(no NIC)");
            rows.push(Row {
                label: format!(
                    "{} DHCPv4 enabled on {}",
                    checkbox(state.active_nic().is_some_and(|nic| nic.dhcp_v4)),
                    nic_name
                ),
                action: RowAction::ToggleDhcp,
            });
            rows.push(Row {
                label: format!(
                    "{} IPv6 SLAAC/RA enabled on {}",
                    checkbox(state.active_nic().is_some_and(|nic| nic.ipv6_slaac)),
                    nic_name
                ),
                action: RowAction::ToggleIpv6,
            });
            rows.push(Row {
                label: format!(
                    "{} Use static IPv4 on {} (currently {})",
                    checkbox(state.active_nic().is_some_and(|nic| nic.static_mode)),
                    nic_name,
                    if state.active_nic().is_some_and(|nic| nic.static_mode) {
                        "static"
                    } else {
                        "dhcpv4"
                    }
                ),
                action: RowAction::ToggleStatic,
            });
            rows.push(Row {
                label: field_line(state, FieldId::StaticAddress, "static address"),
                action: RowAction::Field(FieldId::StaticAddress),
            });
            rows.push(Row {
                label: field_line(state, FieldId::StaticGateway, "static gateway"),
                action: RowAction::Field(FieldId::StaticGateway),
            });
            rows.push(Row {
                label: field_line(state, FieldId::StaticDns, "DNS servers"),
                action: RowAction::Field(FieldId::StaticDns),
            });
            rows.push(Row {
                label: format!("[ Scan Wi-Fi ]  status: {}", state.wifi_scan_status),
                action: RowAction::WifiScan,
            });
            for (index, network) in state.wifi_networks.iter().enumerate() {
                rows.push(Row {
                    label: format!(
                        "{} Wi-Fi {} [{}] signal {}",
                        if state.selected_wifi == Some(index) { "(*)" } else { "( )" },
                        network.ssid,
                        network.security.as_str(),
                        network.signal
                    ),
                    action: RowAction::SelectWifi(index),
                });
            }
            rows.push(Row {
                label: field_line(state, FieldId::WifiSsid, "Wi-Fi SSID"),
                action: RowAction::Field(FieldId::WifiSsid),
            });
            rows.push(Row {
                label: format!(
                    "Wi-Fi security : (*) {}  ([Space] cycles)",
                    state.wifi_security.as_str()
                ),
                action: RowAction::CycleWifiSecurity,
            });
            rows.push(Row {
                label: field_line(state, FieldId::WifiPassword, "Wi-Fi password"),
                action: RowAction::Field(FieldId::WifiPassword),
            });
            rows.push(Row {
                label: format!(
                    "[ Check connectivity ]  {}",
                    state.check_connectivity_status_text()
                ),
                action: RowAction::CheckConnectivity,
            });
        }
        Page::Desktop => {
            for (index, control) in state.desktop_controls().iter().enumerate() {
                let value = if let Some(edit) =
                    state.desktop_edit.as_ref().filter(|edit| edit.path == control.path)
                {
                    format!("{}_ [editing]", edit.text)
                } else {
                    control.value.clone()
                };
                let control_marker = match control.kind {
                    DesktopControlKind::Bool => {
                        format!("{} ", checkbox(control.value == "true"))
                    }
                    _ => String::new(),
                };
                rows.push(Row {
                    label: format!(
                        "{}{} = {}  [services.desktop.{}]{}",
                        control_marker,
                        control.label,
                        value,
                        control.path,
                        if control.changed { " [changed]" } else { "" }
                    ),
                    action: RowAction::DesktopControl(index),
                });
            }
            for (index, control) in state.rio_controls().iter().enumerate() {
                rows.push(Row {
                    label: format!(
                        "{} = {}  [services.desktop.{}]{}",
                        control.label,
                        control.value,
                        control.id,
                        if control.changed { " [changed]" } else { "" }
                    ),
                    action: RowAction::RioControl(index),
                });
            }
        }
        Page::Services => {
            for (index, service) in state.selection.service_rows(&state.catalog).iter().enumerate()
            {
                rows.push(Row {
                    label: format!(
                        "{} {}  arch {} — {} — requires {}",
                        checkbox(service.selected),
                        service.name,
                        service.arches,
                        service.description,
                        service.required_summary
                    ),
                    action: RowAction::Service(index),
                });
            }
        }
        Page::Packages => {
            rows.push(Row {
                label: format!(
                    "package source : (*) {}  ([Space] cycles)",
                    state.package_source.as_str()
                ),
                action: RowAction::PackageSource,
            });
            if state.package_source == PackageSource::Remote {
                rows.push(Row {
                    label: field_line(state, FieldId::RemoteIndex, "remote index"),
                    action: RowAction::Field(FieldId::RemoteIndex),
                });
            }
            for (index, package) in state.selection.package_rows(&state.catalog).iter().enumerate()
            {
                let provenance =
                    package.provenance.map(|provenance| provenance.label()).unwrap_or("unselected");
                let required = if package.required_by.is_empty() {
                    "-".to_owned()
                } else {
                    package.required_by.join(", ")
                };
                rows.push(Row {
                    label: format!(
                        "{} {}{}  [{}]  required by: {} — {}",
                        checkbox(package.selected),
                        package.id,
                        if package.source_tree { " (source tree)" } else { "" },
                        provenance,
                        required,
                        package.description
                    ),
                    action: RowAction::Package(index),
                });
            }
        }
        Page::AutoStart => {
            let apps = state.catalog.autostart_apps();
            for (index, app) in apps.iter().enumerate() {
                rows.push(Row {
                    label: format!(
                        "{} {}  command {}  — {} — requires package {}",
                        checkbox(state.autostart_selected.contains(&app.id)),
                        app.name,
                        app.command,
                        app.description,
                        app.package
                    ),
                    action: RowAction::Autostart(index),
                });
            }
            rows.push(Row {
                label: "[ Positions… ]  open visual mock-rio layout editor seam".to_owned(),
                action: RowAction::Positions,
            });
        }
        Page::Review => {
            for (index, disk) in core.hw.disks.iter().enumerate() {
                let selected = core.selected_disk_idx == Some(index) && !core.ephemeral_diskless;
                rows.push(Row {
                    label: format!(
                        "{} {} — {} ({} GiB){}",
                        if selected { "(*)" } else { "( )" },
                        disk.dev_dir,
                        disk.model,
                        disk.total_bytes / GIB,
                        if selected { "  [selected]" } else { "" }
                    ),
                    action: RowAction::Disk(index),
                });
            }
            rows.push(Row {
                label: format!("{} ram-ephemeral diskless mode", checkbox(core.ephemeral_diskless)),
                action: RowAction::ToggleEphemeral,
            });
            rows.push(Row {
                label: "[ Reset desktop values to defaults ]".to_owned(),
                action: RowAction::ResetDesktop,
            });
            rows.push(Row {
                label: "[ Continue to destructive confirmation ]".to_owned(),
                action: RowAction::Continue,
            });
        }
        Page::Commit => {
            rows.push(Row {
                label: format!(
                    "{} I understand this is a factory reset: prior users, credentials, configurations and data will be erased",
                    checkbox(state.confirm_checkbox)
                ),
                action: RowAction::ConfirmAck,
            });
            if state.reentry {
                rows.push(Row {
                    label: field_line(state, FieldId::ErasePhrase, "type ERASE"),
                    action: RowAction::Field(FieldId::ErasePhrase),
                });
            }
            rows.push(Row {
                label: if state.reentry {
                    "[ Apply factory reset (erase) ]".to_owned()
                } else {
                    "[ Apply factory reset ]".to_owned()
                },
                action: RowAction::Apply,
            });
        }
    }
    rows
}

fn field_line(state: &FlowState, field: FieldId, label: &str) -> String {
    let value = state.field_visible(field);
    let error = state.field_error(field).map(|error| format!("   ! {error}")).unwrap_or_default();
    format!("{:<17}: {}{}", label, value, error)
}

fn checkbox(on: bool) -> &'static str {
    if on { "[x]" } else { "[ ]" }
}

fn editor_key_for(key: Key) -> Option<EditorKey> {
    match key {
        Key::Tab => Some(EditorKey::Tab),
        Key::Backtab => Some(EditorKey::BackTab),
        Key::Left => Some(EditorKey::Left),
        Key::Right => Some(EditorKey::Right),
        Key::Up => Some(EditorKey::Up),
        Key::Down => Some(EditorKey::Down),
        Key::Char('r') => Some(EditorKey::ToggleResizeMode),
        Key::Char('g') => Some(EditorKey::ToggleGridSnap),
        Key::Home => Some(EditorKey::Raise),
        Key::End => Some(EditorKey::Lower),
        Key::Char('z') => Some(EditorKey::CycleZOrder),
        Key::Char(']') => Some(EditorKey::WorkspaceNext),
        Key::Char('[') => Some(EditorKey::WorkspacePrev),
        Key::Char('d') | Key::Backspace => Some(EditorKey::Delete),
        _ => None,
    }
}

/// Runs the interactive wizard until the operator commits or quits.
pub fn run_tui<C: ConsoleIo>(core: &mut WizardCore, console: &mut C) -> Result<TuiOutcome, String> {
    run_tui_with_options(core, console, TuiOptions::default())
}

/// Runs the TUI with injected seams / re-entry flag.
pub fn run_tui_with_options<C: ConsoleIo>(
    core: &mut WizardCore,
    console: &mut C,
    options: TuiOptions,
) -> Result<TuiOutcome, String> {
    let mut decoder = KeyDecoder::new();
    let mut state = FlowState::new(core);
    state.reentry = options.reentry;
    state.revalidate_fields();
    let mut probe: Box<dyn NetworkProbe> =
        options.network_probe.unwrap_or_else(|| Box::new(StubNetworkProbe::default()));
    let mut page = Page::from_core_step(core.step);
    let mut cursor = 0usize;
    let mut input: Option<InputState> = None;
    let mut editor: Option<Box<dyn PositionsEditor>> = None;
    let mut dialog_focus = DialogFocus::Continue;
    let mut status: Option<String> = None;
    let mut preview_scroll = 0usize;
    let mut apply_phase = ApplyPhase::Idle;

    loop {
        let rows = rows_for(core, &state, page);
        if !rows.is_empty() {
            cursor = cursor.min(rows.len() - 1);
        } else {
            cursor = 0;
        }
        render(
            core,
            &state,
            console,
            page,
            cursor,
            &rows,
            input.as_ref(),
            editor.as_deref(),
            dialog_focus,
            status.as_deref(),
            &apply_phase,
            preview_scroll,
        )?;
        let mut buf = [0u8; 256];
        let read = console.read(&mut buf)?;
        let keys = if read == 0 { decoder.finish() } else { decoder.push(&buf[..read]) };
        if read == 0 && keys.is_empty() {
            return Err("console closed before commit".to_owned());
        }

        for key in keys {
            if let Some(editor_box) = editor.as_mut() {
                match key {
                    Key::Esc | Key::Char('q') => {
                        editor = None;
                        status = Some("positions cancelled; layout unchanged".to_owned());
                    }
                    Key::Char('s') => {
                        let result = match editor_box.validate() {
                            Ok(()) => Ok(editor_box.startup_windows()),
                            Err(error) => Err(error),
                        };
                        match result {
                            Ok(windows) => match state.save_positions_windows(windows) {
                                Ok(()) => {
                                    state.sync_core(core);
                                    status = Some(format!(
                                        "positions saved: {} startupWindows entry(ies)",
                                        state.startup_windows.len()
                                    ));
                                    editor = None;
                                }
                                Err(error) => {
                                    status = Some(format!("positions invalid: {error}"));
                                    apply_phase = ApplyPhase::Failed(error);
                                }
                            },
                            Err(error) => {
                                status = Some(format!("positions invalid: {error}"));
                                apply_phase = ApplyPhase::Failed(error);
                            }
                        }
                    }
                    Key::Char('n') => {
                        status = Some("positions editor open; Save or Esc first".to_owned());
                    }
                    other => {
                        if let Some(editor_key) = editor_key_for(other) {
                            let result = editor_box.handle_key(editor_key);
                            if !result.warnings.is_empty() {
                                status = Some(result.warnings.join("; "));
                            }
                            if result.changed {
                                apply_phase = ApplyPhase::Idle;
                            }
                        }
                    }
                }
                continue;
            }
            if state.dialog.is_some() {
                match key {
                    Key::Left | Key::Right | Key::Tab | Key::Backtab => {
                        dialog_focus = match dialog_focus {
                            DialogFocus::Continue => DialogFocus::Cancel,
                            DialogFocus::Cancel => DialogFocus::Continue,
                        };
                    }
                    Key::Char('y') => {
                        let outcome = state.confirm_dialog(true);
                        apply_cascade(&mut state, core, outcome, &mut status);
                    }
                    Key::Char('n') | Key::Esc => {
                        state.confirm_dialog(false);
                        status = Some("dependency warning cancelled".to_owned());
                    }
                    Key::Enter | Key::Space => {
                        let cont = dialog_focus == DialogFocus::Continue;
                        let outcome = state.confirm_dialog(cont);
                        if cont {
                            apply_cascade(&mut state, core, outcome, &mut status);
                        } else {
                            status = Some("dependency warning cancelled".to_owned());
                        }
                    }
                    Key::Quit => return Ok(TuiOutcome::Quit),
                    _ => {}
                }
                continue;
            }
            if let Some(ref mut input_state) = input {
                match key {
                    Key::Esc => {
                        match &input_state.original {
                            InputOriginal::Field(backup) => {
                                if let InputTarget::Field(field) = input_state.target {
                                    state.restore_field(field, backup.clone());
                                }
                            }
                            InputOriginal::Desktop(raw) => {
                                state.restore_desktop_raw(raw.clone());
                            }
                        }
                        input = None;
                        status = Some("edit cancelled".to_owned());
                    }
                    Key::Enter => match &input_state.target {
                        InputTarget::Field(field) => {
                            if let Some(error) = state.field_error(*field) {
                                status = Some(format!("{}: {error}", field.label()));
                            } else {
                                if matches!(
                                    field,
                                    FieldId::Sysname | FieldId::Domain | FieldId::Endpoint
                                ) {
                                    state.sync_core(core);
                                }
                                status = None;
                                input = None;
                            }
                        }
                        InputTarget::Desktop(_) => match state.commit_desktop_edit() {
                            Ok(()) => {
                                state.sync_core(core);
                                status = Some("desktop setting updated".to_owned());
                                input = None;
                            }
                            Err(error) => {
                                status = Some(format!("services.desktop: {error}"));
                            }
                        },
                    },
                    Key::Backspace => match &input_state.target {
                        InputTarget::Field(field) => {
                            let field = *field;
                            input_state.cursor = state.backspace_field(field, input_state.cursor);
                            if matches!(
                                field,
                                FieldId::Sysname | FieldId::Domain | FieldId::Endpoint
                            ) {
                                state.sync_core(core);
                            }
                        }
                        InputTarget::Desktop(path) => {
                            let path = path.clone();
                            if let Some(edit) = state.desktop_edit.clone()
                                && edit.path == path
                            {
                                let mut chars: Vec<char> = edit.text.chars().collect();
                                let at = input_state.cursor.min(chars.len());
                                if at > 0 {
                                    chars.remove(at - 1);
                                    input_state.cursor = at - 1;
                                }
                                let text: String = chars.into_iter().collect();
                                match state.update_desktop_edit_text(&text) {
                                    Ok(()) => state.sync_core(core),
                                    Err(error) => {
                                        status = Some(format!("services.desktop: {error}"))
                                    }
                                }
                            }
                        }
                    },
                    Key::Left => input_state.cursor = input_state.cursor.saturating_sub(1),
                    Key::Right => input_state.cursor = input_state.cursor.saturating_add(1),
                    Key::Home => input_state.cursor = 0,
                    Key::End => {
                        input_state.cursor = match &input_state.target {
                            InputTarget::Field(field) => state.field_char_len(*field),
                            InputTarget::Desktop(_) => state
                                .desktop_edit
                                .as_ref()
                                .map(|edit| edit.text.chars().count())
                                .unwrap_or(0),
                        };
                    }
                    Key::Space => {
                        insert_input_char(&mut state, core, input_state, ' ', &mut status);
                    }
                    Key::Char(ch) => {
                        insert_input_char(&mut state, core, input_state, ch, &mut status);
                    }
                    _ => {}
                }
                continue;
            }

            match key {
                Key::Quit => return Ok(TuiOutcome::Quit),
                Key::Esc => return Ok(TuiOutcome::Quit),
                Key::Char('q') => return Ok(TuiOutcome::Quit),
                Key::Char('n') => {
                    page = page.next();
                    cursor = 0;
                    status = None;
                }
                Key::Char('p') => {
                    page = page.prev();
                    cursor = 0;
                    status = None;
                }
                Key::Tab | Key::Right => {
                    if page == Page::Commit && key == Key::Tab {
                        cursor =
                            (cursor + 1).min(rows_for(core, &state, page).len().saturating_sub(1));
                    } else {
                        page = page.next();
                        cursor = 0;
                        status = None;
                    }
                }
                Key::Backtab | Key::Left => {
                    if page == Page::Commit && key == Key::Backtab {
                        cursor = cursor.saturating_sub(1);
                    } else {
                        page = page.prev();
                        cursor = 0;
                        status = None;
                    }
                }
                Key::Up => cursor = cursor.saturating_sub(1),
                Key::Down => cursor = cursor.saturating_add(1).min(rows.len().saturating_sub(1)),
                Key::Home => cursor = 0,
                Key::End => cursor = rows.len().saturating_sub(1),
                Key::Char('e') if page == Page::Review => {
                    core.ephemeral_diskless = !core.ephemeral_diskless;
                    core.regenerate_or_patch_nix();
                    state.sync_core(core);
                    status = Some(format!(
                        "ram-ephemeral diskless mode {}",
                        if core.ephemeral_diskless { "enabled" } else { "disabled" }
                    ));
                }
                Key::Char('r') if page == Page::Review => {
                    state.reset_desktop(core);
                    status = Some("desktop settings reset to defaults".to_owned());
                }
                Key::Char('s') if page == Page::UserNetwork => {
                    state.wifi_networks = probe.scan_wifi();
                    state.selected_wifi = None;
                    state.wifi_scan_status =
                        format!("{} Wi-Fi network(s) found", state.wifi_networks.len());
                    status = Some(state.wifi_scan_status.clone());
                }
                Key::Char('c') if page == Page::UserNetwork => {
                    let snapshot = NetworkSnapshot {
                        nics: state.nics.clone(),
                        wifi_ssid: state.wifi_ssid.clone(),
                        wifi_security: state.wifi_security.clone(),
                        remote_index: state.remote_index.clone(),
                    };
                    state.connectivity = probe.check_connectivity(&snapshot);
                    status = Some(state.check_connectivity_status_text());
                }
                Key::Char('u') if page == Page::Review => {
                    preview_scroll = preview_scroll.saturating_sub(8)
                }
                Key::Char('j') if page == Page::Review => {
                    preview_scroll = preview_scroll.saturating_add(8)
                }
                Key::Space | Key::Enter => {
                    if page == Page::Welcome {
                        page = page.next();
                        cursor = 0;
                        status = None;
                        continue;
                    }
                    let Some(row) = rows_for(core, &state, page).get(cursor).cloned() else {
                        continue;
                    };
                    if row.action == RowAction::Continue {
                        page = if page == Page::Review { Page::Commit } else { page.next() };
                        cursor = 0;
                        status = Some("continue".to_owned());
                        continue;
                    }
                    let outcome = activate_row(
                        core,
                        &mut state,
                        &mut input,
                        &mut editor,
                        options.positions_factory.as_ref(),
                        &mut probe,
                        &mut status,
                        &mut apply_phase,
                        row.action,
                    )?;
                    if let Some(outcome) = outcome {
                        return Ok(outcome);
                    }
                }
                _ => {}
            }
        }
    }
}

fn insert_input_char(
    state: &mut FlowState,
    core: &mut WizardCore,
    input_state: &mut InputState,
    ch: char,
    status: &mut Option<String>,
) {
    if ch.is_control() {
        return;
    }
    match &input_state.target {
        InputTarget::Field(field) => {
            let field = *field;
            input_state.cursor = state.insert_field_char(field, input_state.cursor, ch);
            if matches!(field, FieldId::Sysname | FieldId::Domain | FieldId::Endpoint) {
                state.sync_core(core);
            }
            *status = state.field_error(field).map(|error| format!("{}: {error}", field.label()));
        }
        InputTarget::Desktop(path) => {
            let path = path.clone();
            if let Some(edit) = state.desktop_edit.clone()
                && edit.path == path
            {
                let mut chars: Vec<char> = edit.text.chars().collect();
                let at = input_state.cursor.min(chars.len());
                chars.insert(at, ch);
                input_state.cursor = at + 1;
                let text: String = chars.into_iter().collect();
                match state.update_desktop_edit_text(&text) {
                    Ok(()) => {
                        state.sync_core(core);
                        *status = None;
                    }
                    Err(error) => *status = Some(format!("services.desktop: {error}")),
                }
            }
        }
    }
}

fn apply_cascade(
    state: &mut FlowState,
    core: &mut WizardCore,
    outcome: Option<CascadeOutcome>,
    status: &mut Option<String>,
) {
    if let Some(outcome) = outcome {
        if !outcome.removed_services.is_empty() || !outcome.removed_autostart.is_empty() {
            state.sync_autostart_windows();
            state.sync_core(core);
            *status = Some(format!(
                "deselected package {} and cascaded services:{} auto-start:{}",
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
            state.sync_core(core);
            *status = Some(format!("package {} updated", outcome.package_id));
        }
    } else if state.dialog.is_some() {
        *status = Some("dependency warning: confirm cascade".to_owned());
    }
}

fn open_field_input(
    state: &mut FlowState,
    field: FieldId,
    input: &mut Option<InputState>,
    status: &mut Option<String>,
) {
    let original = state.field_value_for_backup(field);
    state.set_field_any(field, "");
    state.revalidate_fields();
    *input = Some(InputState {
        target: InputTarget::Field(field),
        cursor: 0,
        original: InputOriginal::Field(original),
    });
    *status = None;
}

#[allow(clippy::too_many_arguments)]
fn activate_row(
    core: &mut WizardCore,
    state: &mut FlowState,
    input: &mut Option<InputState>,
    editor: &mut Option<Box<dyn PositionsEditor>>,
    factory: Option<&PositionsEditorFactory>,
    probe: &mut Box<dyn NetworkProbe>,
    status: &mut Option<String>,
    apply_phase: &mut ApplyPhase,
    action: RowAction,
) -> Result<Option<TuiOutcome>, String> {
    match action {
        RowAction::Field(field) => open_field_input(state, field, input, status),
        RowAction::CycleTopology => {
            state.cycle_topology(core);
            *status = Some(format!("topology: {}", state.topology.as_str()));
        }
        RowAction::CycleJoinMethod => {
            state.join_method = state.cycle_join_method();
            state.revalidate_fields();
            state.sync_core(core);
        }
        RowAction::CycleUnlock => {
            state.unlock_policy = state.cycle_unlock_policy();
            state.sync_core(core);
        }
        RowAction::SelectNic(index) => {
            state.selected_nic = index;
            state.revalidate_fields();
            *status = Some(format!(
                "selected interface {}",
                state.active_nic().map(|nic| nic.name.as_str()).unwrap_or("?")
            ));
        }
        RowAction::ToggleDhcp => {
            if let Some(nic) = state.active_nic_mut() {
                nic.dhcp_v4 = !nic.dhcp_v4;
            }
        }
        RowAction::ToggleIpv6 => {
            if let Some(nic) = state.active_nic_mut() {
                nic.ipv6_slaac = !nic.ipv6_slaac;
            }
        }
        RowAction::ToggleStatic => {
            if let Some(nic) = state.active_nic_mut() {
                nic.static_mode = !nic.static_mode;
            }
            state.revalidate_fields();
            *status =
                state.first_field_error().or_else(|| Some("static IPv4 mode toggled".to_owned()));
        }
        RowAction::WifiScan => {
            state.wifi_networks = probe.scan_wifi();
            state.selected_wifi = None;
            state.wifi_scan_status =
                format!("{} Wi-Fi network(s) found", state.wifi_networks.len());
            *status = Some(state.wifi_scan_status.clone());
        }
        RowAction::SelectWifi(index) => {
            if let Some(network) = state.wifi_networks.get(index).cloned() {
                state.selected_wifi = Some(index);
                state.wifi_ssid = network.ssid.clone();
                state.wifi_security = network.security.clone();
                state.revalidate_fields();
                *status = Some(format!("selected Wi-Fi {}", network.ssid));
            }
        }
        RowAction::CycleWifiSecurity => {
            state.wifi_security = state.wifi_security.cycle();
            state.revalidate_fields();
        }
        RowAction::CheckConnectivity => {
            let snapshot = NetworkSnapshot {
                nics: state.nics.clone(),
                wifi_ssid: state.wifi_ssid.clone(),
                wifi_security: state.wifi_security.clone(),
                remote_index: state.remote_index.clone(),
            };
            state.connectivity = probe.check_connectivity(&snapshot);
            *status = Some(state.check_connectivity_status_text());
        }
        RowAction::DesktopControl(index) => {
            let result = state.activate_desktop_control(index, Some(core));
            match result {
                Ok(()) => {
                    if let Some(edit) = state.desktop_edit.clone() {
                        let original = state.desktop_raw.clone();
                        input.replace(InputState {
                            target: InputTarget::Desktop(edit.path),
                            cursor: edit.text.chars().count(),
                            original: InputOriginal::Desktop(original),
                        });
                        *status =
                            Some("desktop setting editing (Enter saves, Esc cancels)".to_owned());
                    } else {
                        *status = Some("desktop setting updated".to_owned());
                    }
                }
                Err(error) => *status = Some(format!("services.desktop: {error}")),
            }
        }
        RowAction::RioControl(index) => {
            if let Err(error) = state.activate_rio_control(index, Some(core)) {
                *status = Some(format!("services.desktop: {error}"));
            } else {
                *status = Some("rio desktop behavior updated".to_owned());
            }
        }
        RowAction::Service(index) => {
            let services = state.catalog.services.clone();
            if let Some(service) = services.get(index) {
                let was_on = state.selection.is_service_enabled(&service.id);
                state.toggle_service(&service.id);
                state.sync_core(core);
                *status = Some(format!(
                    "service {} {}",
                    service.id,
                    if was_on { "disabled" } else { "enabled" }
                ));
            }
        }
        RowAction::PackageSource => {
            state.package_source = state.package_source.cycle();
            state.revalidate_fields();
            state.package_fetch_status = match state.package_source {
                PackageSource::Local => "local catalog ready".to_owned(),
                PackageSource::Remote => {
                    "remote signed index: waiting for networking/staging".to_owned()
                }
            };
            *status = Some(format!("package source: {}", state.package_source.as_str()));
        }
        RowAction::Package(index) => {
            let packages = state.catalog.packages.clone();
            if let Some(package) = packages.get(index) {
                let package_id = package.id.clone();
                let outcome = state.request_package_toggle(&package_id);
                apply_cascade(state, core, outcome, status);
            }
        }
        RowAction::Autostart(index) => {
            let apps = state.catalog.autostart_apps();
            if let Some(app) = apps.get(index) {
                let app_id = app.id.clone();
                let name = app.name.clone();
                state.toggle_autostart_app(&app_id);
                state.sync_core(core);
                *status = Some(format!("auto-start {} toggled", name));
            }
        }
        RowAction::Positions => {
            let apps = state.editor_apps();
            let windows = state.startup_windows.clone();
            *editor = Some(match factory {
                Some(factory) => factory(apps, windows),
                None => Box::new(UnavailablePositionsEditor::new(apps, windows)),
            });
            *status = Some(
                "Positions editor open: arrows move/resize, Tab focus, r resize, g grid, [ ] workspace, z z-order, s Save, Esc Cancel"
                    .to_owned(),
            );
            *apply_phase = ApplyPhase::Idle;
        }
        RowAction::Disk(index) => {
            core.selected_disk_idx = Some(index);
            core.ephemeral_diskless = false;
            state.sync_core(core);
            *status = Some(format!(
                "selected disk {}",
                core.hw.disks.get(index).map(|disk| disk.dev_dir.as_str()).unwrap_or("?")
            ));
        }
        RowAction::ToggleEphemeral => {
            core.ephemeral_diskless = !core.ephemeral_diskless;
            core.regenerate_or_patch_nix();
            state.sync_core(core);
            *status = Some(format!(
                "ram-ephemeral diskless mode {}",
                if core.ephemeral_diskless { "enabled" } else { "disabled" }
            ));
        }
        RowAction::ResetDesktop => {
            state.reset_desktop(core);
            *status = Some("desktop settings reset to defaults".to_owned());
        }
        RowAction::Continue => {
            *status = Some("continue to destructive confirmation".to_owned());
            // Page transition is handled by caller layout; return signal via none.
        }
        RowAction::ConfirmAck => {
            state.confirm_checkbox = !state.confirm_checkbox;
            *status = Some(if state.confirm_checkbox {
                "destructive authorization checked".to_owned()
            } else {
                "destructive authorization unchecked".to_owned()
            });
        }
        RowAction::Apply => {
            if let Err(error) = state.can_commit() {
                *status = Some(format!("blocked: {error}"));
                *apply_phase = ApplyPhase::Failed(error);
                return Ok(None);
            }
            if let Err(error) = &core.last_validation {
                *status = Some(format!("validation failed: {error}"));
                *apply_phase = ApplyPhase::Failed(error.clone());
                return Ok(None);
            }
            *apply_phase = ApplyPhase::Validating;
            return match core.write_stage_files() {
                Ok(generation) => {
                    *apply_phase = ApplyPhase::Ready;
                    *status = Some(format!(
                        "staged configuration.nix and hardware.nix ({}…)",
                        &generation.generation_blake3[..16.min(generation.generation_blake3.len())]
                    ));
                    Ok(Some(TuiOutcome::Committed))
                }
                Err(error) => {
                    *status = Some(format!("staging failed: {error}"));
                    *apply_phase = ApplyPhase::Failed(error);
                    Ok(None)
                }
            };
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
fn render<C: ConsoleIo>(
    core: &WizardCore,
    state: &FlowState,
    console: &mut C,
    page: Page,
    cursor: usize,
    rows: &[Row],
    input: Option<&InputState>,
    editor: Option<&dyn PositionsEditor>,
    dialog_focus: DialogFocus,
    status: Option<&str>,
    apply_phase: &ApplyPhase,
    preview_scroll: usize,
) -> Result<(), String> {
    let mut out = String::with_capacity(8192);
    out.push_str("\x1b[2J\x1b[H");
    out.push_str(
        "================================================================================\n",
    );
    out.push_str(&format!(
        " Plan r9 installer [{}] step {}/9: {}\n",
        core.hw.arch,
        page.index() + 1,
        page.title()
    ));
    out.push_str(" [Tab/Right] next  [Shift-Tab/Left] back  [Up/Down] move  [Space/Enter] activate/edit  [q] quit\n");
    out.push_str(
        "================================================================================\n\n",
    );

    if let Some(editor) = editor {
        render_editor(console, &mut out, editor, status);
        console.write_all(out.as_bytes())?;
        return Ok(());
    }

    if let Some(input) = input {
        match &input.target {
            InputTarget::Field(field) => {
                let visible = state.field_visible(*field);
                out.push_str(&format!(" > {}: {}\n", field.label(), visible));
            }
            InputTarget::Desktop(path) => {
                let text = state
                    .desktop_edit
                    .as_ref()
                    .filter(|edit| edit.path == *path)
                    .map(|edit| edit.text.clone())
                    .unwrap_or_default();
                out.push_str(&format!(" > services.desktop.{path}: {text}\n"));
            }
        }
        if let Some(error) = &state.desktop_edit_error {
            out.push_str(&format!("   ! services.desktop: {error}\n"));
        }
        if let Some(error) = status {
            out.push_str(&format!("   ! {error}\n"));
        }
        out.push_str("\n [Enter] commit  [Esc] cancel  [Left/Right] cursor  [Backspace] delete\n");
        console.write_all(out.as_bytes())?;
        return Ok(());
    }

    match page {
        Page::Welcome => {
            for line in welcome_lines(state.reentry) {
                out.push_str(&format!(" {line}\n\n"));
            }
            out.push_str(" No mutation occurs on this page.\n");
        }
        Page::Identity => {}
        Page::UserNetwork => {
            out.push_str(" Passwords and Wi-Fi PSKs are masked here and never written to Nix, previews or logs.\n\n");
        }
        Page::Desktop => {
            out.push_str(" Controls generated from services.desktop schema. Changed values are marked [changed].\n\n");
        }
        Page::Services => {
            out.push_str(" Multi-select service catalog (Space/Enter toggles). Selecting cpusrv offers guided mesh provisioning using the identity topology/domain.\n\n");
        }
        Page::Packages => {
            out.push_str(" Package provenance: explicit, inherited, explicit+inherited. Deselecting a required program opens a warning dialog naming affected services.\n\n");
        }
        Page::AutoStart => {
            out.push_str(" Selecting an auto-start app also selects its required package; startupWindows entries are emitted for every selected app.\n\n");
        }
        Page::Review => {
            match &core.last_validation {
                Ok(digest) => {
                    out.push_str(&format!(" [VALID] BLAKE3 {}\n", &digest[..32.min(digest.len())]))
                }
                Err(error) => out.push_str(&format!(" [SCHEMA ERROR] {error}\n")),
            }
            out.push_str(" [Space/Enter] row action  [e] toggle ram-ephemeral  [r] reset desktop  [u/j] scroll preview\n\n");
        }
        Page::Commit => {
            out.push_str(" DESTRUCTIVE FACTORY RESET: validation and staging run before erase; prior users, credentials,\n");
            out.push_str(" configurations, NVRAM, keys, PSKs, vaults, Wi-Fi credentials, CRLs, tickets and data are erased.\n");
            out.push_str(" gen-0000 recovery installer is preserved.\n\n");
            match &core.last_validation {
                Ok(digest) => out.push_str(&format!(
                    " validation: GREEN (digest {})\n",
                    &digest[..32.min(digest.len())]
                )),
                Err(error) => out.push_str(&format!(" validation: BLOCKED — {error}\n")),
            }
            match state.validate_dependencies() {
                Ok(()) => out.push_str(" dependencies: GREEN\n"),
                Err(error) => out.push_str(&format!(" dependencies: BLOCKED — {error}\n")),
            }
            match apply_phase {
                ApplyPhase::Idle => out.push_str(" apply phase: idle\n\n"),
                ApplyPhase::Validating => out.push_str(" apply phase: validating\n\n"),
                ApplyPhase::Staging => out.push_str(" apply phase: staging\n\n"),
                ApplyPhase::Ready => out.push_str(" apply phase: staged/ready\n\n"),
                ApplyPhase::Failed(error) => {
                    out.push_str(&format!(" apply phase: FAILED — {error}\n\n"))
                }
            }
            if state.reentry {
                out.push_str(
                    " Re-entry requires the checkbox and the exact typed phrase ERASE.\n\n",
                );
            }
        }
    }

    if page != Page::Welcome {
        for (index, row) in rows.iter().enumerate() {
            let marker = if index == cursor { ">" } else { " " };
            out.push_str(&format!(" {} {}\n", marker, row.label));
        }
    }

    if page == Page::Services {
        for warning in core.role_warnings() {
            out.push_str(&format!("   ! {warning}\n"));
        }
    }
    if page == Page::Packages {
        out.push_str(&format!("\n package fetch/verify status: {}\n", state.package_fetch_status));
    }
    if page == Page::AutoStart {
        out.push_str("\n startupWindows:\n");
        if state.startup_windows.is_empty() {
            out.push_str("   (none yet; select an auto-start app or use Positions)\n");
        } else {
            for window in &state.startup_windows {
                out.push_str(&format!(
                    "   {} workspace {} command {} label {}\n",
                    format_window_geometry(window),
                    window.workspace,
                    window.command,
                    window.label.as_deref().unwrap_or("-")
                ));
            }
        }
    }
    if page == Page::Desktop {
        let changes = state.changed_desktop_leaves();
        out.push_str(&format!(
            "\n services.desktop values changed from defaults: {}\n",
            changes.len()
        ));
        for change in changes {
            out.push_str(&format!(
                "   services.desktop.{}: {} -> {}\n",
                change.path, change.old_value, change.new_value
            ));
        }
        if let Some(error) = &state.desktop_edit_error {
            out.push_str(&format!("   ! services.desktop: {error}\n"));
        }
    }
    if page == Page::UserNetwork {
        out.push_str(&format!("\n connectivity: {}\n", state.check_connectivity_status_text()));
    }
    if page == Page::Review {
        let summary = state.summary_lines(core);
        out.push_str("\n --- summary ---\n");
        for line in summary {
            out.push_str(&format!("   {line}\n"));
        }
        out.push_str("\n --- configuration.nix (exact, no secrets) ---\n");
        let config_lines: Vec<&str> = core.config_nix_buf.lines().collect();
        let start = preview_scroll.min(config_lines.len());
        for (index, line) in config_lines.iter().enumerate().skip(start).take(40) {
            out.push_str(&format!(" {:>3} | {line}\n", index + 1));
        }
        if config_lines.len() > start + 40 {
            out.push_str(&format!(
                "   … {} more line(s); [j]/[u] scroll\n",
                config_lines.len() - (start + 40)
            ));
        }
        out.push_str("\n --- hardware.nix (exact) ---\n");
        for (index, line) in core.hardware_nix_buf.lines().enumerate() {
            out.push_str(&format!(" {:>3} | {line}\n", index + 1));
        }
    }

    if let Some(dialog) = &state.dialog {
        out.push_str(
            "\n================================================================================\n",
        );
        out.push_str(" DEPENDENCY WARNING\n");
        out.push_str(&format!(" {}\n", dialog.message));
        out.push_str(&format!(
            " {} Continue   {} Cancel   ([Left/Right] select, [Enter] confirm, [y]/[n], [Esc] cancel)\n",
            if dialog_focus == DialogFocus::Continue { "[>]" } else { "[ ]" },
            if dialog_focus == DialogFocus::Cancel { "[>]" } else { "[ ]" }
        ));
        out.push_str(
            "================================================================================\n",
        );
    }

    if let Some(status) = status {
        out.push_str(&format!("\n STATUS: {status}\n"));
    } else if matches!(page, Page::Identity | Page::UserNetwork | Page::Commit)
        && let Some(error) = state.first_field_error()
    {
        out.push_str(&format!("\n VALIDATION: {error}\n"));
    }
    console.write_all(out.as_bytes())
}

fn render_editor<C: ConsoleIo>(
    console: &mut C,
    out: &mut String,
    editor: &dyn PositionsEditor,
    status: Option<&str>,
) {
    let canvas = editor.canvas();
    out.push_str(&format!(
        " === {} — {} ({}, {}, grid {}) ===\n\n",
        editor.title(),
        canvas.resolution,
        canvas.geometry_mode,
        canvas.interaction_mode,
        if canvas.grid_snap { "on" } else { "off" }
    ));
    if let Some(notice) = &canvas.notice {
        out.push_str(&format!(" NOTICE: {notice}\n\n"));
    }
    out.push_str(&format!(
        " Canvas {}x{}; {} dummy window(s)\n\n",
        canvas.width,
        canvas.height,
        canvas.windows.len()
    ));
    for window in &canvas.windows {
        out.push_str(&format!(
            " {} {}  x={} y={} w={} h={}  ws{}  command {}{}\n",
            if window.focused { ">" } else { " " },
            window.label,
            window.x,
            window.y,
            window.width,
            window.height,
            window.workspace,
            window.command,
            if window.selected { "  [selected]" } else { "" }
        ));
    }
    if canvas.windows.is_empty() {
        out.push_str(" (no dummy windows)\n");
    }
    out.push_str("\n [Arrows] move/resize  [Tab] focus  [r] resize mode  [g] grid  [[ ]] workspace  [z] z-order  [Home/End] raise/lower  [d] delete  [s] Save  [Esc] Cancel\n");
    if let Some(status) = status {
        out.push_str(&format!("\n STATUS: {status}\n"));
    }
    let _ = console;
}

fn format_window_geometry(window: &StartupWindow) -> String {
    let geom = |value: &r9_nixcfg::r9_desktop_config::GeometryValue| match value {
        r9_nixcfg::r9_desktop_config::GeometryValue::Px(n) => format!("{n}px"),
        r9_nixcfg::r9_desktop_config::GeometryValue::Text(text) => text.clone(),
    };
    format!(
        "x={} y={} width={} height={}",
        geom(&window.x),
        geom(&window.y),
        geom(&window.width),
        geom(&window.height)
    )
}

/// A scripted console for host tests.
#[derive(Clone, Debug, Default)]
pub struct ScriptedConsole {
    pub input: Vec<u8>,
    pub position: usize,
    pub output: String,
    pub chunk: usize,
}

impl ScriptedConsole {
    pub fn new(input: impl Into<Vec<u8>>) -> Self {
        Self { input: input.into(), position: 0, output: String::new(), chunk: usize::MAX }
    }

    pub fn with_chunk_size(mut self, chunk: usize) -> Self {
        self.chunk = chunk.max(1);
        self
    }
}

impl ConsoleIo for ScriptedConsole {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        let remaining = self.input.len().saturating_sub(self.position);
        let take = remaining.min(buf.len()).min(self.chunk);
        buf[..take].copy_from_slice(&self.input[self.position..self.position + take]);
        self.position += take;
        Ok(take)
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.output.push_str(std::str::from_utf8(bytes).map_err(|e| e.to_string())?);
        Ok(())
    }
}
