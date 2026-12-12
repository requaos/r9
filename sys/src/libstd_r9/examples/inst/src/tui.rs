#![forbid(unsafe_code)]

//! `/dev/cons` TUI frontend for the installer.
//!
//! The screen is rendered on any [`ConsoleIo`], so the whole wizard is tested
//! without a terminal.  The live console holds `/dev/consctl` open with
//! `rawon`; dropping [`RawConsGuard`] always writes `rawoff` again.  No
//! termios, `ioctl`, or libc is involved.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use crate::wizard::{GIB, MIB, TopologyChoice, WizardCore, WizardStep};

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
            let decoded = std::str::from_utf8(&self.pending[..width]).ok().and_then(|s| s.chars().next());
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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum InputField {
    Sysname,
    Domain,
    Endpoint,
}

struct InputState {
    field: InputField,
    value: String,
}

/// Runs the interactive wizard until the operator commits or quits.
pub fn run_tui<C: ConsoleIo>(core: &mut WizardCore, console: &mut C) -> Result<TuiOutcome, String> {
    let mut decoder = KeyDecoder::new();
    let mut cursor = 0usize;
    let mut input: Option<InputState> = None;

    loop {
        render(core, console, cursor, input.as_ref())?;
        let mut buf = [0u8; 256];
        let read = console.read(&mut buf)?;
        let keys = if read == 0 { decoder.finish() } else { decoder.push(&buf[..read]) };
        if read == 0 && keys.is_empty() {
            return Err("console closed before commit".to_owned());
        }

        for key in keys {
            if let Some(ref mut state) = input {
                match key {
                    Key::Enter => {
                        let field = state.field;
                        let value = state.value.trim().to_owned();
                        input = None;
                        match field {
                            InputField::Sysname if !value.is_empty() => core.sysname = value,
                            InputField::Domain if !value.is_empty() => core.domain = value,
                            InputField::Endpoint if !value.is_empty() => {
                                core.join_endpoints = vec![value];
                            }
                            _ => {}
                        }
                        core.user_customized_nix = false;
                        core.regenerate_or_patch_nix();
                    }
                    Key::Backspace => {
                        state.value.pop();
                    }
                    Key::Esc | Key::Quit => input = None,
                    Key::Char(ch) => state.value.push(ch),
                    Key::Space => state.value.push(' '),
                    _ => {}
                }
                continue;
            }

            match key {
                Key::Quit => return Ok(TuiOutcome::Quit),
                Key::Left | Key::Backtab => {
                    core.step = core.step.prev();
                    cursor = 0;
                }
                Key::Right | Key::Tab => {
                    core.step = core.step.next();
                    cursor = 0;
                }
                Key::Up | Key::Home => cursor = cursor.saturating_sub(1),
                Key::Down | Key::End => cursor = cursor.saturating_add(1),
                Key::Char('q') => return Ok(TuiOutcome::Quit),
                Key::Char('n') => {
                    core.step = core.step.next();
                    cursor = 0;
                }
                Key::Char('p') => {
                    core.step = core.step.prev();
                    cursor = 0;
                }
                Key::Char('e') if core.step == WizardStep::Storage => {
                    core.ephemeral_diskless = !core.ephemeral_diskless;
                    core.regenerate_or_patch_nix();
                }
                Key::Char('r') if core.step == WizardStep::Review => {
                    core.user_customized_nix = false;
                    core.regenerate_or_patch_nix();
                }
                Key::Space | Key::Enter => match core.step {
                    WizardStep::Topology => {
                        let choice = match cursor % 3 {
                            0 => TopologyChoice::CompanySeedDa,
                            1 => TopologyChoice::StandaloneFullNode,
                            _ => TopologyChoice::JoinExistingDomain,
                        };
                        core.apply_topology_preset(choice);
                    }
                    WizardStep::Identity => match cursor % 4 {
                        0 => input =
                            Some(InputState { field: InputField::Sysname, value: String::new() }),
                        1 => input =
                            Some(InputState { field: InputField::Domain, value: String::new() }),
                        2 => {
                            core.unlock_policy = match core.unlock_policy {
                                r9_nixcfg::schema::UnlockPolicy::Passphrase => {
                                    r9_nixcfg::schema::UnlockPolicy::PlatformSeed
                                }
                                r9_nixcfg::schema::UnlockPolicy::PlatformSeed => {
                                    r9_nixcfg::schema::UnlockPolicy::Ephemeral
                                }
                                r9_nixcfg::schema::UnlockPolicy::Ephemeral => {
                                    r9_nixcfg::schema::UnlockPolicy::DualOperator
                                }
                                r9_nixcfg::schema::UnlockPolicy::DualOperator => {
                                    r9_nixcfg::schema::UnlockPolicy::Passphrase
                                }
                            };
                        }
                        _ => input =
                            Some(InputState { field: InputField::Endpoint, value: String::new() }),
                    },
                    WizardStep::Roles => {
                        match cursor % 8 {
                            0 => core.roles.venti = !core.roles.venti,
                            1 => core.roles.fossil = !core.roles.fossil,
                            2 => core.roles.cpu = !core.roles.cpu,
                            3 => core.roles.gpu = !core.roles.gpu,
                            4 => core.roles.desktop = !core.roles.desktop,
                            5 => core.roles.audio_export = !core.roles.audio_export,
                            6 => core.roles.r9sl = !core.roles.r9sl,
                            _ => core.roles.dmz_enroll = !core.roles.dmz_enroll,
                        }
                        core.regenerate_or_patch_nix();
                    }
                    WizardStep::Storage => {
                        if !core.hw.disks.is_empty() {
                            core.selected_disk_idx = Some(cursor % core.hw.disks.len());
                            core.ephemeral_diskless = false;
                            core.regenerate_or_patch_nix();
                        }
                    }
                    WizardStep::Review => {
                        core.step = WizardStep::Commit;
                        cursor = 0;
                    }
                    WizardStep::Commit => {
                        if core.last_validation.is_ok() {
                            return Ok(TuiOutcome::Committed);
                        }
                    }
                },
                _ => {}
            }
        }
    }
}

fn render<C: ConsoleIo>(
    core: &WizardCore,
    console: &mut C,
    cursor: usize,
    input: Option<&InputState>,
) -> Result<(), String> {
    let mut out = String::with_capacity(4096);
    out.push_str("\x1b[2J\x1b[H");
    out.push_str("==============================================================================\n");
    out.push_str(&format!(" {}\n", core.title()));
    out.push_str(" [Up/Down] move  [Space/Enter] select  [Tab/Right] next  [Shift-Tab] back  [q] quit\n");
    out.push_str("==============================================================================\n\n");

    if let Some(state) = input {
        out.push_str(&format!(" > {}: {}", input_label(state.field), state.value));
        out.push_str("_\n\n");
        console.write_all(out.as_bytes())?;
        return Ok(());
    }

    match core.step {
        WizardStep::Topology => {
            for (index, (choice, label)) in [
                (TopologyChoice::CompanySeedDa, "1A  Company seed domain authority (da01)"),
                (TopologyChoice::StandaloneFullNode, "1B  Standalone full-stack node"),
                (TopologyChoice::JoinExistingDomain, "2   Join an existing mesh domain"),
            ]
            .iter()
            .enumerate()
            {
                out.push_str(&format!(
                    " {} {} {}\n",
                    marker(cursor, index),
                    radio(core.topology == *choice),
                    label
                ));
            }
        }
        WizardStep::Identity => {
            let fields = [
                format!("sysname        : {}", core.sysname),
                format!("domain         : {}", core.domain),
                format!("unlock policy  : {}", core.unlock_policy.as_str()),
                format!("endpoint       : {}", core.join_endpoints.join(", ")),
            ];
            for (index, field) in fields.iter().enumerate() {
                out.push_str(&format!(" {} {field}\n", marker(cursor, index)));
            }
            if core.topology == TopologyChoice::JoinExistingDomain {
                out.push_str("\n Pairing SAS appears after the domain authority approves the CSR.\n");
            }
        }
        WizardStep::Roles => {
            let rows = [
                (core.roles.venti, "venti     immutable BLAKE3 CAS"),
                (core.roles.fossil, "fossil    snapshot file server"),
                (core.roles.cpu, "cpu       exportfs compute worker"),
                (core.roles.gpu, "gpu       #G Venus + r9-infer"),
                (core.roles.desktop, "desktop   rio + vdbar + acme"),
                (core.roles.audio_export, "audio     export #A sink"),
                (core.roles.r9sl, "r9sl      #V Wayland microVM"),
                (core.roles.dmz_enroll, "dmz       subordinate enrollment"),
            ];
            for (index, (enabled, label)) in rows.iter().enumerate() {
                out.push_str(&format!(
                    " {} {} {label}\n",
                    marker(cursor, index),
                    checkbox(*enabled)
                ));
            }
            for warning in core.role_warnings() {
                out.push_str(&format!("   ! {warning}\n"));
            }
        }
        WizardStep::Storage => {
            out.push_str(&format!(
                " ram-ephemeral: {}  (press [e] to toggle)\n\n",
                if core.ephemeral_diskless { "ENABLED" } else { "disabled" }
            ));
            if core.hw.disks.is_empty() {
                out.push_str(" no /dev/sd* or /dev/nvme* found; diskless mode is required\n");
            } else {
                for (index, disk) in core.hw.disks.iter().enumerate() {
                    out.push_str(&format!(
                        " {} {} {} — {} ({} GiB)\n",
                        marker(cursor, index),
                        radio(!core.ephemeral_diskless && core.selected_disk_idx == Some(index)),
                        disk.dev_dir,
                        disk.model,
                        disk.total_bytes / GIB
                    ));
                }
                out.push_str("\n 8 KiB-aligned plan:\n");
                for partition in core.planned_partitions() {
                    out.push_str(&format!(
                        "   {:<10} start={:<12} size={} MiB\n",
                        partition.name,
                        partition.start_byte,
                        partition.size_bytes / MIB
                    ));
                }
            }
        }
        WizardStep::Review => {
            match &core.last_validation {
                Ok(digest) => {
                    out.push_str(&format!(" [VALID] BLAKE3 {}\n", &digest[..32.min(digest.len())]));
                }
                Err(error) => out.push_str(&format!(" [SCHEMA ERROR] {error}\n")),
            }
            out.push_str(" [Space] continue  [r] reset preset\n\n --- configuration.nix ---\n");
            for (index, line) in core.config_nix_buf.lines().take(28).enumerate() {
                out.push_str(&format!(" {:>3} | {line}\n", index + 1));
            }
        }
        WizardStep::Commit => {
            out.push_str(" Ready to stage /tmp/inst-stage/{hardware,configuration}.nix and run:\n");
            out.push_str("   /bin/r9-rebuild install --config <stage>/configuration.nix --yes\n\n");
            match &core.last_validation {
                Ok(digest) => out.push_str(&format!(
                    " validation: GREEN (digest {})\n\n [Space/Enter] install, [q] abort\n",
                    &digest[..32.min(digest.len())]
                )),
                Err(error) => {
                    out.push_str(&format!(" validation: BLOCKED — {error}\n"));
                }
            }
        }
    }
    console.write_all(out.as_bytes())
}

fn marker(cursor: usize, index: usize) -> &'static str {
    if cursor % 8 == index { ">" } else { " " }
}

fn radio(on: bool) -> &'static str {
    if on { "(*)" } else { "( )" }
}

fn checkbox(on: bool) -> &'static str {
    if on { "[x]" } else { "[ ]" }
}

fn input_label(field: InputField) -> &'static str {
    match field {
        InputField::Sysname => "sysname",
        InputField::Domain => "domain",
        InputField::Endpoint => "authority endpoint",
    }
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
