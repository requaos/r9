#![forbid(unsafe_code)]

//! `r9-gpui` graphical installer frontend.
//!
//! The view is a pure projection of [`WizardCore`]: the step sidebar,
//! topology cards, the eight-hex SAS badge and the live `.nix` preview all
//! become `r9-gpui` scene batches.  `run_gui` falls back to the `/dev/cons`
//! TUI when neither `#G` nor `/dev/draw` is present.

use std::path::Path;

use r9_draw::{Color, Rectangle};
use r9_gpui::event::{EventLoop, PlatformEvent};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive};
use r9_gpui::{
    KeyDownEvent, PresentedFrame, PresenterError, R9Platform, ScenePresenter, WindowOptions,
};

use crate::wizard::{
    SasFingerprint, TopologyChoice, WizardCore, WizardStep, compute_sas_fingerprint,
};

/// The fallback message `run_with` prints when no display exists.
pub const GUI_UNAVAILABLE: &str =
    "r9-gpui: #G and /dev/draw are absent; falling back to the /dev/cons TUI";

const SIDEBAR_W: i32 = 230;
const HEADER_H: i32 = 52;
const STEP_H: i32 = 46;
const CARD_H: i32 = 120;
const BG: Color = Color(0xF8FA_FCFF);
const SIDEBAR_BG: Color = Color(0xE2E8_F0FF);
const TEXT: Color = Color(0x0F17_2AFF);
const MUTED: Color = Color(0x6474_8BFF);
const ACCENT: Color = Color(0x0F76_6EFF);
const BORDER: Color = Color(0xCBD5_E1FF);
const CARD_BG: Color = Color(0xFFFF_FFFF);
const CARD_SELECTED: Color = Color(0xCCFB_F1FF);
const OK: Color = Color(0x15_803DFF);
const WARN: Color = Color(0xB453_09FF);

/// Whether this namespace can open a graphical window.
pub fn display_available() -> bool {
    Path::new("/dev/gpu/clone").exists()
        || Path::new("/dev/draw/new").exists()
        || Path::new("/dev/draw").exists()
}

/// What the graphical wizard decided.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum GuiOutcome {
    /// The operator committed the configuration.
    Committed,
    /// The operator quit without committing.
    Quit,
}

/// What one key did.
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

/// The testable graphical view over a `WizardCore`.
pub struct InstGui<'a> {
    core: &'a mut WizardCore,
    step_index: usize,
    cursor: usize,
    width: i32,
    height: i32,
    sas: SasFingerprint,
    preview: Vec<String>,
    status: Option<String>,
}

impl<'a> InstGui<'a> {
    /// Build the view over `core`.
    pub fn new(core: &'a mut WizardCore, width: i32, height: i32) -> Self {
        let mut view = Self {
            core,
            step_index: 0,
            cursor: 0,
            width: width.max(640),
            height: height.max(480),
            sas: SasFingerprint { hex_code: String::new(), word_code: String::new() },
            preview: Vec::new(),
            status: None,
        };
        view.step_index =
            WizardStep::ALL.iter().position(|step| *step == view.core.step).unwrap_or(0);
        view.refresh();
        view
    }

    fn refresh(&mut self) {
        self.sas = sas_for(self.core);
        self.preview = self.core.config_nix_buf.lines().take(28).map(str::to_owned).collect();
        self.cursor = match self.core.step {
            WizardStep::Topology => self.topology_index(),
            WizardStep::Storage => self.core.selected_disk_idx.unwrap_or(0),
            _ => 0,
        };
    }

    fn topology_index(&self) -> usize {
        match self.core.topology {
            TopologyChoice::CompanySeedDa => 0,
            TopologyChoice::StandaloneFullNode => 1,
            TopologyChoice::JoinExistingDomain => 2,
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

    /// The current `.nix` preview lines.
    pub fn nix_preview(&self) -> &[String] {
        &self.preview
    }

    /// The active step.
    pub fn step(&self) -> WizardStep {
        WizardStep::ALL[self.step_index.min(WizardStep::ALL.len() - 1)]
    }

    /// The selected list row.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The last status or validation error.
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// Feed one key.
    pub fn handle_key(&mut self, event: &KeyDownEvent) -> GuiAction {
        let key = event.keystroke.key.as_str();
        match key {
            "up" | "home" => {
                self.cursor = self.cursor.saturating_sub(1);
                GuiAction::Changed
            }
            "down" | "end" => {
                self.cursor = self.cursor.saturating_add(1);
                GuiAction::Changed
            }
            "tab" | "right" => self.move_step(1),
            "backtab" | "left" => self.move_step(-1),
            "escape" | "q" => GuiAction::Quit,
            "space" | "enter" => self.activate(),
            _ => GuiAction::None,
        }
    }

    fn move_step(&mut self, delta: isize) -> GuiAction {
        let count = WizardStep::ALL.len() as isize;
        let next = (self.step_index as isize + delta).rem_euclid(count) as usize;
        self.step_index = next;
        self.core.step = WizardStep::ALL[next];
        self.refresh();
        GuiAction::Changed
    }

    fn activate(&mut self) -> GuiAction {
        match self.core.step {
            WizardStep::Topology => {
                let choice = match self.cursor % 3 {
                    0 => TopologyChoice::CompanySeedDa,
                    1 => TopologyChoice::StandaloneFullNode,
                    _ => TopologyChoice::JoinExistingDomain,
                };
                self.core.apply_topology_preset(choice);
                self.refresh();
                GuiAction::Changed
            }
            WizardStep::Identity => {
                self.cursor = (self.cursor + 1) % 4;
                GuiAction::Changed
            }
            WizardStep::Roles => {
                let enabled = match self.cursor % 8 {
                    0 => &mut self.core.roles.venti,
                    1 => &mut self.core.roles.fossil,
                    2 => &mut self.core.roles.cpu,
                    3 => &mut self.core.roles.gpu,
                    4 => &mut self.core.roles.desktop,
                    5 => &mut self.core.roles.audio_export,
                    6 => &mut self.core.roles.r9sl,
                    _ => &mut self.core.roles.dmz_enroll,
                };
                *enabled = !*enabled;
                self.core.user_customized_nix = false;
                self.core.regenerate_or_patch_nix();
                self.refresh();
                GuiAction::Changed
            }
            WizardStep::Storage => {
                if !self.core.hw.disks.is_empty() {
                    self.core.selected_disk_idx = Some(self.cursor % self.core.hw.disks.len());
                    self.core.ephemeral_diskless = false;
                    self.core.user_customized_nix = false;
                    self.core.regenerate_or_patch_nix();
                    self.refresh();
                }
                GuiAction::Changed
            }
            WizardStep::Review => {
                self.step_index = 5;
                self.core.step = WizardStep::Commit;
                self.refresh();
                GuiAction::Changed
            }
            WizardStep::Commit => {
                if self.core.last_validation.is_ok() {
                    GuiAction::Commit
                } else {
                    self.status = self.core.last_validation.clone().err();
                    GuiAction::None
                }
            }
        }
    }

    /// Build the scene.
    pub fn build_scene(&self) -> Scene {
        let mut scene = Scene::new(Rectangle::from_coords(0, 0, self.width, self.height));
        push(&mut scene, Rectangle::from_coords(0, 0, self.width, self.height), BG);
        push(&mut scene, Rectangle::from_coords(0, 0, SIDEBAR_W, self.height), SIDEBAR_BG);
        push(&mut scene, Rectangle::from_coords(0, 0, self.width, HEADER_H), Color::WHITE);

        for (index, step) in WizardStep::ALL.iter().enumerate() {
            let y = HEADER_H + 18 + index as i32 * STEP_H;
            let rect = Rectangle::from_coords(12, y, SIDEBAR_W - 12, y + STEP_H - 8);
            let selected = index == self.step_index;
            let quad = Quad::new(rect, if selected { CARD_SELECTED } else { SIDEBAR_BG })
                .with_border(if selected { ACCENT } else { BORDER }, [1.0; 4])
                .with_radius([6.0; 4]);
            scene.push(ScenePrimitive::Quad(quad));
            push(&mut scene, Rectangle::from_coords(20, y + 10, 148, y + 14), TEXT);
            push(&mut scene, Rectangle::from_coords(20, y + 19, 120, y + 22), MUTED);
            if selected {
                push(&mut scene, Rectangle::from_coords(8, y + 4, 11, rect.max.y - 4), ACCENT);
            }
            let _ = step;
        }

        push(&mut scene, Rectangle::from_coords(SIDEBAR_W + 22, 14, SIDEBAR_W + 420, 18), TEXT);
        push(&mut scene, Rectangle::from_coords(SIDEBAR_W + 22, 25, SIDEBAR_W + 300, 28), MUTED);
        let badge = Rectangle::from_coords(self.width - 248, 10, self.width - 18, 42);
        scene.push(ScenePrimitive::Quad(
            Quad::new(badge, ACCENT)
                .with_border(Color(0x0B5F_59FF), [1.0; 4])
                .with_radius([6.0; 4]),
        ));
        let digits = self.sas.hex_code.chars().filter(|ch| ch.is_ascii_hexdigit()).count();
        for digit in 0..digits.min(8) {
            let x = badge.min.x + 10 + digit as i32 * 18;
            push(
                &mut scene,
                Rectangle::from_coords(x, badge.min.y + 12, x + 10, badge.min.y + 23),
                Color::WHITE,
            );
        }

        let content_x = SIDEBAR_W + 22;
        match self.core.step {
            WizardStep::Topology => {
                for (index, choice) in [
                    TopologyChoice::CompanySeedDa,
                    TopologyChoice::StandaloneFullNode,
                    TopologyChoice::JoinExistingDomain,
                ]
                .iter()
                .enumerate()
                {
                    let x = content_x + index as i32 * 250;
                    let rect =
                        Rectangle::from_coords(x, HEADER_H + 20, x + 230, HEADER_H + 20 + CARD_H);
                    let selected = *choice == self.core.topology;
                    scene.push(ScenePrimitive::Quad(
                        Quad::new(rect, if selected { CARD_SELECTED } else { CARD_BG })
                            .with_border(if selected { ACCENT } else { BORDER }, [2.0; 4])
                            .with_radius([8.0; 4]),
                    ));
                    push(
                        &mut scene,
                        Rectangle::from_coords(
                            rect.min.x + 14,
                            rect.min.y + 16,
                            rect.max.x - 14,
                            rect.min.y + 21,
                        ),
                        TEXT,
                    );
                    push(
                        &mut scene,
                        Rectangle::from_coords(
                            rect.min.x + 14,
                            rect.min.y + 34,
                            rect.max.x - 40,
                            rect.min.y + 38,
                        ),
                        MUTED,
                    );
                    push(
                        &mut scene,
                        Rectangle::from_coords(
                            rect.min.x + 14,
                            rect.min.y + 44,
                            rect.max.x - 80,
                            rect.min.y + 47,
                        ),
                        MUTED,
                    );
                    if selected {
                        push(
                            &mut scene,
                            Rectangle::from_coords(
                                rect.min.x + 14,
                                rect.max.y - 20,
                                rect.min.x + 64,
                                rect.max.y - 14,
                            ),
                            ACCENT,
                        );
                    }
                }
            }
            WizardStep::Identity => {
                for row in 0..4 {
                    let y = HEADER_H + 28 + row * 34;
                    push(
                        &mut scene,
                        Rectangle::from_coords(content_x, y, content_x + 540, y + 26),
                        CARD_BG,
                    );
                    push(
                        &mut scene,
                        Rectangle::from_coords(content_x + 10, y + 10, content_x + 400, y + 14),
                        TEXT,
                    );
                }
                push(
                    &mut scene,
                    Rectangle::from_coords(
                        content_x,
                        HEADER_H + 180,
                        content_x + 300,
                        HEADER_H + 184,
                    ),
                    ACCENT,
                );
            }
            WizardStep::Roles => {
                for row in 0..8usize {
                    let y = HEADER_H + 22 + row as i32 * 30;
                    let enabled = [
                        self.core.roles.venti,
                        self.core.roles.fossil,
                        self.core.roles.cpu,
                        self.core.roles.gpu,
                        self.core.roles.desktop,
                        self.core.roles.audio_export,
                        self.core.roles.r9sl,
                        self.core.roles.dmz_enroll,
                    ][row];
                    push(
                        &mut scene,
                        Rectangle::from_coords(content_x, y, content_x + 12, y + 12),
                        if enabled { OK } else { BORDER },
                    );
                    push(
                        &mut scene,
                        Rectangle::from_coords(content_x + 22, y + 4, content_x + 300, y + 8),
                        TEXT,
                    );
                }
                for (index, warning) in self.core.role_warnings().iter().enumerate() {
                    let width = (warning.chars().count() * 6).clamp(40, 600) as i32;
                    push(
                        &mut scene,
                        Rectangle::from_coords(
                            content_x,
                            HEADER_H + 270 + index as i32 * 16,
                            content_x + width,
                            HEADER_H + 273 + index as i32 * 16,
                        ),
                        WARN,
                    );
                }
            }
            WizardStep::Storage => {
                for (index, disk) in self.core.hw.disks.iter().enumerate() {
                    let y = HEADER_H + 24 + index as i32 * 34;
                    let selected =
                        self.core.selected_disk_idx == Some(index) && !self.core.ephemeral_diskless;
                    push(
                        &mut scene,
                        Rectangle::from_coords(content_x, y, content_x + 600, y + 28),
                        if selected { CARD_SELECTED } else { CARD_BG },
                    );
                    push(
                        &mut scene,
                        Rectangle::from_coords(content_x + 10, y + 11, content_x + 430, y + 15),
                        if selected { ACCENT } else { TEXT },
                    );
                    let _ = disk;
                }
                for (index, partition) in self.core.planned_partitions().iter().enumerate() {
                    let y = HEADER_H + 220 + index as i32 * 16;
                    push(
                        &mut scene,
                        Rectangle::from_coords(content_x, y, content_x + 500, y + 3),
                        MUTED,
                    );
                    let _ = partition;
                }
            }
            WizardStep::Review | WizardStep::Commit => {
                let validation = match &self.core.last_validation {
                    Ok(_) => OK,
                    Err(_) => WARN,
                };
                push(
                    &mut scene,
                    Rectangle::from_coords(
                        content_x,
                        HEADER_H + 14,
                        content_x + 260,
                        HEADER_H + 18,
                    ),
                    validation,
                );
                let panel = Rectangle::from_coords(
                    content_x,
                    HEADER_H + 34,
                    self.width - 18,
                    self.height - 18,
                );
                push(&mut scene, panel, CARD_BG);
                for (index, line) in self.preview.iter().enumerate() {
                    let y = panel.min.y + 10 + index as i32 * 15;
                    if y + 3 > panel.max.y - 4 {
                        break;
                    }
                    let width = (line.chars().count() * 6)
                        .min((panel.dx() - 24).max(0) as usize)
                        .max(20) as i32;
                    push(
                        &mut scene,
                        Rectangle::from_coords(
                            panel.min.x + 10,
                            y,
                            panel.min.x + 10 + width,
                            y + 3,
                        ),
                        MUTED,
                    );
                }
            }
        }

        if let Some(status) = &self.status {
            push(
                &mut scene,
                Rectangle::from_coords(
                    SIDEBAR_W + 22,
                    self.height - 34,
                    self.width - 18,
                    self.height - 10,
                ),
                Color(0xFEE2_E2FF),
            );
            let width = (status.chars().count() * 6).clamp(40, 700) as i32;
            push(
                &mut scene,
                Rectangle::from_coords(
                    SIDEBAR_W + 30,
                    self.height - 24,
                    SIDEBAR_W + 30 + width,
                    self.height - 20,
                ),
                WARN,
            );
        }
        scene
    }

    /// Present the scene through a testable seam.
    pub fn present(
        &self,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<PresentedFrame, PresenterError> {
        presenter.resize(self.width as u32, self.height as u32)?;
        presenter.render(&self.build_scene())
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

fn push(scene: &mut Scene, rect: Rectangle, color: Color) {
    if !rect.is_empty() {
        scene.push(ScenePrimitive::Quad(Quad::new(rect, color)));
    }
}

/// Run the graphical wizard, or report that the display is absent.
pub fn run_gui(core: &mut WizardCore) -> Result<GuiOutcome, String> {
    if !display_available() {
        return Err(GUI_UNAVAILABLE.to_owned());
    }
    let platform = R9Platform::new("r9-inst").map_err(|err| format!("#G init failed: {err}"))?;
    let window = platform
        .open_window(WindowOptions::new("Plan r9 installer", 1180, 760))
        .map_err(|err| format!("open installer window: {err}"))?;
    let mut keyboard =
        r9_draw::input::Keyboardctl::open().map_err(|err| format!("open /dev/cons: {err}"))?;
    let mut input = EventLoop::new();
    let mut view = InstGui::new(core, 1180, 760);
    loop {
        window.draw(&view.build_scene()).map_err(|err| err.to_string())?;
        let key = keyboard.read_key().map_err(|err| format!("read /dev/cons: {err}"))?;
        if let PlatformEvent::KeyDown(event) = input.push_key(key) {
            match view.handle_key(&event) {
                GuiAction::Commit => return Ok(GuiOutcome::Committed),
                GuiAction::Quit => return Ok(GuiOutcome::Quit),
                GuiAction::Changed | GuiAction::None => {}
            }
        }
    }
}
