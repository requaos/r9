use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use inst::tui::{
    Key, KeyDecoder, RUNE_DOWN, RUNE_LEFT, RUNE_RIGHT, RUNE_UP, RawConsGuard, ScriptedConsole,
    TuiOptions, TuiOutcome, run_tui, run_tui_with_options,
};
use inst::widget::editor::{
    EditorApp, EditorCanvasView, EditorKey, EditorResult, EditorWindowView, PositionsEditor,
};
use inst::widget::flow::{FrontendCatalog, StubNetworkProbe, WifiNetwork, WifiSecurity};
use inst::wizard::{GIB, HardwareInventory, ProbedDisk, ProbedNic, TopologyChoice, WizardCore};
use r9_nixcfg::r9_desktop_config::{GeometryValue, StartupWindow};

fn decode(bytes: &[u8]) -> Vec<Key> {
    KeyDecoder::new().push(bytes)
}

#[test]
fn ansi_csi_sequences_decode_to_arrow_keys() {
    assert_eq!(
        decode(b"\x1b[A\x1b[B\x1b[C\x1b[D\x1b[Z\x1b[H\x1b[F"),
        vec![Key::Up, Key::Down, Key::Right, Key::Left, Key::Backtab, Key::Home, Key::End]
    );
}

#[test]
fn plan9_private_use_runes_decode_to_arrows() {
    let mut bytes = Vec::new();
    for rune in [RUNE_UP, RUNE_DOWN, RUNE_LEFT, RUNE_RIGHT, '\u{F00D}', '\u{F013}'] {
        let mut scratch = [0u8; 4];
        bytes.extend_from_slice(rune.encode_utf8(&mut scratch).as_bytes());
    }
    assert_eq!(
        decode(&bytes),
        vec![Key::Up, Key::Down, Key::Left, Key::Right, Key::Home, Key::End]
    );
}

#[test]
fn utf8_characters_survive_arbitrary_chunk_boundaries() {
    for text in ["é", "晶", "𝄞", "aé晶𝄞"] {
        let bytes = text.as_bytes();
        for split in 0..=bytes.len() {
            let mut decoder = KeyDecoder::new();
            let mut keys = decoder.push(&bytes[..split]);
            keys.extend(decoder.push(&bytes[split..]));
            keys.extend(decoder.finish());
            let expected: Vec<Key> = text.chars().map(Key::Char).collect();
            assert_eq!(keys, expected, "split at {split} of {text}");
        }
    }
}

#[test]
fn control_characters_map_to_editing_keys() {
    assert_eq!(
        decode(b"\r\n \t\x08\x7f\x03"),
        vec![
            Key::Enter,
            Key::Enter,
            Key::Space,
            Key::Tab,
            Key::Backspace,
            Key::Backspace,
            Key::Quit
        ]
    );
}

#[test]
fn a_lone_escape_is_held_until_the_next_read_or_finish() {
    let mut decoder = KeyDecoder::new();
    assert!(decoder.push(b"\x1b").is_empty());
    assert_eq!(decoder.push(b"[A"), vec![Key::Up]);

    let mut decoder = KeyDecoder::new();
    assert!(decoder.push(b"\x1b").is_empty());
    assert_eq!(decoder.finish(), vec![Key::Esc]);
}

#[test]
fn raw_cons_guard_writes_rawon_and_always_restores_rawoff() {
    let sink = Rc::new(RefCell::new(Vec::<u8>::new()));
    {
        let _guard = RawConsGuard::enter(SharedWriter(sink.clone())).unwrap();
        assert_eq!(&sink.borrow()[..], b"rawon");
    }
    assert_eq!(&sink.borrow()[..], b"rawonrawoff");
    let inactive: RawConsGuard<Vec<u8>> = RawConsGuard::inactive();
    assert!(!inactive.is_active());
}

struct SharedWriter(Rc<RefCell<Vec<u8>>>);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn inventory() -> HardwareInventory {
    HardwareInventory {
        arch: "x86_64".to_owned(),
        disks: vec![ProbedDisk {
            dev_dir: "/dev/nvme0n1".to_owned(),
            model: "Test NVMe".to_owned(),
            total_bytes: 32 * GIB,
            sector_size: 4096,
        }],
        ..HardwareInventory::default()
    }
}

fn desktop_inventory() -> HardwareInventory {
    HardwareInventory {
        has_venus_gpu: true,
        has_draw: true,
        nics: vec![ProbedNic {
            name: "ether0".to_owned(),
            mac: "52:54:00:12:34:56".to_owned(),
            link_up: true,
        }],
        ..inventory()
    }
}

fn new_core(label: &str) -> WizardCore {
    WizardCore::new(inventory(), std::env::temp_dir().join(format!("r9-inst-tui-{label}")))
}

fn desktop_core(label: &str) -> WizardCore {
    WizardCore::new(desktop_inventory(), std::env::temp_dir().join(format!("r9-inst-tui-{label}")))
}

fn downs(count: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..count {
        out.extend_from_slice(b"\x1b[B");
    }
    out
}

fn setup_user_input() -> Vec<u8> {
    // Welcome -> Identity -> User Network, then enter password + confirmation.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"\t\t");
    bytes.extend_from_slice(b"\x1b[B"); // password row
    bytes.push(b' ');
    bytes.extend_from_slice(b"Secret123!");
    bytes.push(b'\r');
    bytes.extend_from_slice(b"\x1b[B"); // confirm row
    bytes.push(b' ');
    bytes.extend_from_slice(b"Secret123!");
    bytes.push(b'\r');
    bytes
}

#[test]
fn tab_navigation_reaches_commit_and_commits_a_valid_preset() {
    let mut core = new_core("commit");
    let mut input = setup_user_input();
    input.extend_from_slice(b"\t\t\t\t\t\t"); // UserNetwork -> Commit (6 steps)
    input.push(b' '); // authorize destructive checkbox
    input.extend_from_slice(b"\x1b[B "); // apply row + space
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    let outcome = run_tui(&mut core, &mut console).unwrap();
    assert_eq!(outcome, TuiOutcome::Committed);
    assert!(console.output.contains("Welcome & reset warning"));
    assert!(console.output.contains("Destructive confirmation & apply"));
    assert!(console.output.contains("DESTRUCTIVE FACTORY RESET"));
    assert!(!console.output.contains("Secret123!"));
    assert!(console.output.contains("**********"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
}

#[test]
fn q_quits_without_touching_validation() {
    let mut core = new_core("quit");
    let mut console = ScriptedConsole::new(b"q".to_vec());
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
}

#[test]
fn role_toggle_and_storage_hotkeys_mutate_the_core() {
    let mut core = new_core("roles");
    let before = core.roles.venti;
    // Four tabs reach Services; row 10 is venti in the service catalog.
    let mut input = vec![b'\t'; 4];
    input.extend_from_slice(&downs(10));
    input.extend_from_slice(b" q");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_ne!(core.roles.venti, before);

    let mut core = new_core("storage");
    let before = core.ephemeral_diskless;
    // Seven tabs reach Review; 'e' flips ram-ephemeral, then quit.
    let mut input = vec![b'\t'; 7];
    input.extend_from_slice(b"eq");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_ne!(core.ephemeral_diskless, before);
}

#[test]
fn identity_editor_accepts_a_typed_sysname() {
    let mut core = new_core("edit");
    // Welcome -> Identity, Space opens the sysname field, type, Enter, quit.
    let mut console = ScriptedConsole::new(b"\t gpu04\rq".to_vec()).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_eq!(core.sysname, "gpu04");
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    assert!(console.output.contains("password"));
}

#[test]
fn topology_selection_cycles_to_join_and_applies_a_preset() {
    let mut core = new_core("topo");
    // Welcome -> Identity; row 2 is topology; two cycles reach Join.
    let mut input = b"\t".to_vec();
    input.extend_from_slice(&downs(2));
    input.extend_from_slice(b"  q");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_eq!(core.topology, TopologyChoice::JoinExistingDomain);
    assert_eq!(core.sysname, "node01");
    assert!(console.output.contains("endpoint"));
}

#[test]
fn tui_masks_secret_entry_and_restores_on_cancel() {
    let mut core = new_core("mask");
    let mut input = b"\t\t".to_vec();
    input.extend_from_slice(b"\x1b[B "); // password row + edit
    input.extend_from_slice(b"TopSecret99!");
    input.extend_from_slice(b"\x1b"); // cancel input (separate read sequence)
    input.extend_from_slice(b"\x1b[B"); // move cursor so status renders before quit
    input.extend_from_slice(b"q");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert!(!console.output.contains("TopSecret99!"));
    assert!(console.output.contains(&"*".repeat("TopSecret99!".len())));
    assert!(console.output.contains("edit cancelled"));
}

#[test]
fn tui_package_dependency_dialog_cancels_and_cascades() {
    let package_index = FrontendCatalog::builtin()
        .packages
        .iter()
        .position(|package| package.id == "cpusrv")
        .expect("cpusrv package");
    let mut input = vec![b'\t'; 5]; // Welcome -> Packages
    input.extend_from_slice(&downs(1 + package_index)); // package source row first
    input.extend_from_slice(b" nq"); // Space opens dialog, n cancels, q quits
    let mut core = new_core("dialog-cancel");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert!(console.output.contains("DEPENDENCY WARNING"));
    assert!(
        console
            .output
            .contains("Deselecting this program also deselects services cpusrv. Continue?")
    );
    assert!(console.output.contains("dependency warning cancelled"));
    assert!(core.roles.cpu, "cancel keeps dependent service enabled");

    let mut input = vec![b'\t'; 5];
    input.extend_from_slice(&downs(1 + package_index));
    input.extend_from_slice(b"  q"); // Space opens, Space activates Continue, q quits
    let mut core = new_core("dialog-continue");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert!(!core.roles.cpu, "Continue cascades dependent service deselection");
    assert!(console.output.contains("cascaded services: cpusrv"));
}

#[test]
fn tui_reentry_requires_checkbox_and_exact_erase_phrase_to_commit() {
    let mut input = setup_user_input();
    input.extend_from_slice(b"\t\t\t\t\t\t"); // -> Commit
    input.extend_from_slice(b" \x1b[B\x1b[B "); // ack, move to Apply, Space -> blocked
    input.extend_from_slice(b"\x1b[A "); // up to ERASE field, open input
    input.extend_from_slice(b"ERASE\r");
    input.extend_from_slice(b"\x1b[B "); // Apply row, Space commits
    let mut core = new_core("reentry");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    let outcome =
        run_tui_with_options(&mut core, &mut console, TuiOptions::default().with_reentry(true))
            .unwrap();
    assert_eq!(outcome, TuiOutcome::Committed);
    assert!(
        console.output.contains("Re-entry requires the checkbox and the exact typed phrase ERASE.")
    );
    assert!(console.output.contains("blocked:"));
    assert!(console.output.contains("ERASE"));
}

struct MockTuiEditor {
    windows: Vec<EditorWindowView>,
}

impl PositionsEditor for MockTuiEditor {
    fn title(&self) -> &str {
        "Mock TUI positions"
    }

    fn canvas(&self) -> EditorCanvasView {
        EditorCanvasView {
            width: 1280,
            height: 720,
            resolution: "1280x720".to_owned(),
            geometry_mode: "normalized".to_owned(),
            interaction_mode: "move".to_owned(),
            grid_snap: false,
            focused: Some(1),
            windows: self.windows.clone(),
            notice: None,
        }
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
        vec![StartupWindow {
            command: "acme".to_owned(),
            x: GeometryValue::Text("25%".to_owned()),
            y: GeometryValue::Text("30%".to_owned()),
            width: GeometryValue::Text("50%".to_owned()),
            height: GeometryValue::Text("40%".to_owned()),
            label: Some("acme".to_owned()),
            workspace: 5,
        }]
    }
}

#[test]
fn tui_positions_button_opens_injected_editor_and_saves() {
    let mut core = desktop_core("positions");
    let apps_seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let apps_log = apps_seen.clone();
    let factory: inst::widget::editor::PositionsEditorFactory = Rc::new(move |apps, _windows| {
        apps_log.borrow_mut().extend(apps.iter().map(|app: &EditorApp| app.id.clone()));
        Box::new(MockTuiEditor {
            windows: vec![EditorWindowView {
                id: 1,
                label: "mock-window".to_owned(),
                command: "acme".to_owned(),
                x: 20,
                y: 30,
                width: 320,
                height: 200,
                workspace: 5,
                focused: true,
                selected: true,
            }],
        })
    });
    let app_count = FrontendCatalog::builtin().autostart_apps().len();
    let mut input = vec![b'\t'; 6]; // Welcome -> AutoStart
    input.push(b' '); // select acme (first auto-start row)
    input.extend_from_slice(&downs(app_count)); // Positions row after apps
    input.extend_from_slice(b" s"); // open editor, Save
    input.push(b'q');
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    let outcome = run_tui_with_options(
        &mut core,
        &mut console,
        TuiOptions::default().with_positions_factory(factory),
    )
    .unwrap();
    assert_eq!(outcome, TuiOutcome::Quit);
    assert!(console.output.contains("Mock TUI positions"));
    assert!(console.output.contains("mock-window"));
    assert!(console.output.contains("1280x720"));
    assert!(console.output.contains("positions saved"));
    assert!(apps_seen.borrow().iter().any(|id| id == "acme"));
    assert!(core.config_nix_buf.contains("startupWindows"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
}

#[test]
fn tui_wifi_scan_uses_injected_probe_and_masks_psk() {
    let mut core = new_core("wifi");
    let probe = StubNetworkProbe {
        wifi: vec![WifiNetwork {
            ssid: "cafe".to_owned(),
            security: WifiSecurity::Wpa2,
            signal: 70,
        }],
        ..StubNetworkProbe::default()
    };
    let mut input = b"\t\t".to_vec(); // Welcome -> UserNetwork
    input.push(b's'); // scan
    // Rows: username0 password1 confirm2 uid3 dhcp4 ipv6 5 static-mode6
    // static fields7/8/9 scan10 wifi11 ssid12 security13 psk14 connectivity15
    input.extend_from_slice(&downs(11));
    input.push(b' '); // select cafe
    input.extend_from_slice(&downs(3)); // -> Wi-Fi password row
    input.extend_from_slice(b" ");
    input.extend_from_slice(b"WifiSecret77!");
    input.push(b'\r');
    input.push(b'q');
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    let outcome = run_tui_with_options(
        &mut core,
        &mut console,
        TuiOptions::default().with_network_probe(Box::new(probe)),
    )
    .unwrap();
    assert_eq!(outcome, TuiOutcome::Quit);
    assert!(console.output.contains("cafe"));
    assert!(console.output.contains("Wi-Fi network(s) found"));
    assert!(!console.output.contains("WifiSecret77!"));
    assert!(console.output.contains(&"*".repeat("WifiSecret77!".len())));
}
