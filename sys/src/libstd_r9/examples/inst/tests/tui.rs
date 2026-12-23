use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use inst::model::{PackageSource, WifiScanEntry, WifiSecurity};
use inst::tui::{
    Key, KeyDecoder, RawConsGuard, RUNE_DOWN, RUNE_LEFT, RUNE_RIGHT, RUNE_UP, ScriptedConsole,
    TuiOptions, TuiOutcome, run_tui, run_tui_with_options,
};
use inst::widget::editor::{
    EditorCanvasView, EditorKey, EditorResult, EditorWindowView, PositionsEditor,
};
use inst::widget::flow::{FlowState, StubNetworkIntegration};
use inst::wizard::{
    GIB, HardwareInventory, ProbedDisk, ProbedNic, RESET_CONFIRM_PHRASE, TopologyChoice, WizardCore,
};
use r9_nixcfg::r9_desktop_config::{GeometryValue, StartupWindow};

fn decode(bytes: &[u8]) -> Vec<Key> {
    KeyDecoder::new().push(bytes)
}

#[test]
fn ansi_csi_sequences_decode_to_arrow_keys() {
    assert_eq!(
        decode(b"\x1b[A\x1b[B\x1b[C\x1b[D\x1b[Z\x1b[H\x1b[F"),
        vec![
            Key::Up,
            Key::Down,
            Key::Right,
            Key::Left,
            Key::Backtab,
            Key::Home,
            Key::End
        ]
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
        has_venus_gpu: true,
        has_draw: true,
        has_vmm: true,
        has_audio: true,
        disks: vec![ProbedDisk {
            dev_dir: "/dev/nvme0n1".to_owned(),
            model: "Test NVMe".to_owned(),
            total_bytes: 32 * GIB,
            sector_size: 4096,
        }],
        nics: vec![
            ProbedNic {
                name: "ether0".to_owned(),
                mac: "52:54:00:12:34:56".to_owned(),
                link_up: true,
                wireless: false,
            },
            ProbedNic {
                name: "wlan0".to_owned(),
                mac: "52:54:00:aa:bb:cc".to_owned(),
                link_up: true,
                wireless: true,
            },
        ],
        ..HardwareInventory::default()
    }
}

fn new_core(label: &str) -> WizardCore {
    WizardCore::new(
        inventory(),
        std::env::temp_dir().join(format!(
            "r9-inst-tui-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )),
    )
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
    input.extend_from_slice(b"\t\t\t\t\t\t"); // UserNetwork -> Commit
    input.push(b' '); // authorize destructive checkbox
    input.extend_from_slice(b"\x1b[B "); // apply row + space
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    let outcome = run_tui(&mut core, &mut console).unwrap();
    assert_eq!(outcome, TuiOutcome::Committed);
    assert!(console.output.contains("Welcome & reset warning"));
    assert!(console.output.contains("Destructive confirmation & apply"));
    assert!(console.output.contains("DESTRUCTIVE FACTORY RESET"));
    assert!(!console.output.contains("Secret123!"));
    assert!(console.output.contains("**********") || console.output.contains(&"*".repeat(10)));
    assert!(core.factory_reset_authorized());
    assert!(core.user_password_set());
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    assert!(core.stage_dir.join("configuration.nix").is_file());
    assert!(core.stage_dir.join("closure.manifest").is_file());
    let _ = std::fs::remove_dir_all(&core.stage_dir);
}

#[test]
fn q_quits_without_touching_validation() {
    let mut core = new_core("quit");
    let before_config = core.config_nix_buf.clone();
    let mut console = ScriptedConsole::new(b"q".to_vec());
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_eq!(core.config_nix_buf, before_config);
    assert!(!core.factory_reset_authorized());
    assert!(!core.stage_dir.exists());
}

#[test]
fn service_and_storage_hotkeys_mutate_core() {
    let mut core = new_core("services");
    let before = core.contributor_enabled("venti");
    assert!(before);
    // Four tabs reach Services; venti is contributor row 3 in shared order.
    let mut input = vec![b'\t'; 4];
    input.extend_from_slice(&downs(3));
    input.extend_from_slice(b" q");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_ne!(core.contributor_enabled("venti"), before);

    let mut core = new_core("storage");
    let before = core.ephemeral_diskless;
    let mut input = vec![b'\t'; 7];
    input.extend_from_slice(b"eq");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_ne!(core.ephemeral_diskless, before);
}

#[test]
fn identity_editor_accepts_a_typed_sysname() {
    let mut core = new_core("edit");
    let mut console = ScriptedConsole::new(b"\t gpu04\rq".to_vec()).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_eq!(core.sysname, "gpu04");
    assert!(core.last_hostname_error.is_none());
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
    assert!(console.output.contains("password"));
}

#[test]
fn topology_selection_cycles_to_join_and_applies_a_preset() {
    let mut core = new_core("topo");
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
fn tui_masks_secret_entry_and_restores_core_on_cancel() {
    let mut core = new_core("mask");
    let mut input = b"\t\t".to_vec();
    input.extend_from_slice(b"\x1b[B ");
    input.extend_from_slice(b"TopSecret99!");
    input.extend_from_slice(b"\x1b");
    input.extend_from_slice(b"\x1b[B");
    input.extend_from_slice(b"q");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert!(!console.output.contains("TopSecret99!"));
    assert!(console.output.contains(&"*".repeat("TopSecret99!".len())));
    assert!(console.output.contains("edit cancelled"));
    assert!(!core.user_password_set());
}

#[test]
fn tui_package_dependency_dialog_cancels_and_cascades_through_core() {
    let probe_core = new_core("probe");
    let probe_flow = FlowState::new(&probe_core);
    let package_index = probe_flow
        .package_rows()
        .iter()
        .position(|row| row.id == "cpusrv")
        .expect("cpusrv package row");
    let mut input = vec![b'\t'; 5]; // Welcome -> Packages
    input.extend_from_slice(&downs(1 + package_index)); // package source row first
    input.extend_from_slice(b" nq");
    let mut core = new_core("dialog-cancel");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert!(console.output.contains("DEPENDENCY WARNING"));
    assert!(console.output.contains("Deselecting this program also deselects services "));
    assert!(console.output.contains("Continue?"));
    assert!(console.output.contains("dependency warning cancelled"));
    assert!(core.contributor_enabled("cpu"));
    assert!(core.last_dependency_warning.is_none());

    let mut input = vec![b'\t'; 5];
    input.extend_from_slice(&downs(1 + package_index));
    input.extend_from_slice(b"  q");
    let mut core = new_core("dialog-continue");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert!(!core.contributor_enabled("cpu"));
    assert!(console.output.contains("cascaded services"));
    assert!(console.output.contains("cpu"));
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
    let outcome = run_tui_with_options(
        &mut core,
        &mut console,
        TuiOptions::default().with_reentry(true),
    )
    .unwrap();
    assert_eq!(outcome, TuiOutcome::Committed);
    assert!(core.is_reentry());
    assert_eq!(core.reset_confirm_phrase, RESET_CONFIRM_PHRASE);
    assert!(core.factory_reset_authorized());
    assert!(console.output.contains("Re-entry requires the checkbox and the exact typed phrase ERASE."));
    assert!(console.output.contains("blocked:"));
    assert!(console.output.contains("ERASE"));
    let _ = std::fs::remove_dir_all(&core.stage_dir);
}

#[test]
fn tui_positions_uses_real_layout_editor_for_keyboard_save_and_cancel() {
    let mut core = new_core("positions");
    let app_count = inst::catalog::auto_start_apps().len();
    // Welcome -> Identity -> UserNetwork -> Desktop -> Services -> Packages -> AutoStart.
    let mut input = vec![b'\t'; 6];
    input.push(b' '); // select app.acme (first auto-start row)
    input.extend_from_slice(&downs(app_count)); // Positions row after apps
    input.extend_from_slice(b" \x1b[C c s"); // open editor, Right, cycle resolution, Save
    input.push(b'q');
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    let outcome = run_tui(&mut core, &mut console).unwrap();
    assert_eq!(outcome, TuiOutcome::Quit);
    assert!(console.output.contains("Positions — mock rio desktop"));
    assert!(console.output.contains("Acme"));
    assert!(console.output.contains("1920 x 1080"));
    assert!(console.output.contains("2560 x 1440") || console.output.contains("Resolution"));
    assert!(console.output.contains("positions saved"));
    assert!(core.auto_start_enabled("app.acme"));
    let placement = core.placement_for_app("app.acme").expect("placement");
    assert!(matches!(
        placement.geometry,
        inst::model::PlacementGeometry::Normalized { .. }
    ));
    assert!(core.config_nix_buf.contains("startupWindows"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);

    // Cancel path preserves saved placement.
    let saved = core.placement_for_app("app.acme").unwrap().geometry;
    let mut input = vec![b'\t'; 6];
    input.extend_from_slice(&downs(app_count)); // Positions row (acme already selected)
    input.extend_from_slice(b" \x1b[C\x1b"); // open, move, then Esc cancel
    input.extend_from_slice(b"\x1b[Bq");
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert!(console.output.contains("positions cancelled"));
    // q in the escape sequence above may be consumed as lone ESC terminator; ensure
    // the placement geometry is still validated regardless.
    assert_eq!(core.placement_for_app("app.acme").unwrap().geometry, saved);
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
            label: Some("Acme".to_owned()),
            workspace: 5,
        }]
    }
}

#[test]
fn tui_positions_injection_seam_still_accepts_mock_editor() {
    let mut core = new_core("positions-mock");
    let apps_seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let apps_log = apps_seen.clone();
    let factory: inst::widget::editor::PositionsEditorFactory = Rc::new(move |apps, _windows| {
        apps_log.borrow_mut().extend(apps.iter().map(|app| app.id.clone()));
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
    let app_count = inst::catalog::auto_start_apps().len();
    let mut input = vec![b'\t'; 6];
    input.push(b' ');
    input.extend_from_slice(&downs(app_count));
    input.extend_from_slice(b" s");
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
    assert!(apps_seen.borrow().iter().any(|id| id == "app.acme"));
    assert!(core.config_nix_buf.contains("startupWindows"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
}

#[test]
fn tui_wifi_scan_uses_g_network_integration_and_masks_psk() {
    let mut core = new_core("wifi");
    let integration = StubNetworkIntegration {
        wifi: [(
            String::from("wlan0"),
            vec![WifiScanEntry {
                ssid: "cafe".to_owned(),
                security: WifiSecurity::Wpa2Psk,
                signal_dbm: -50,
                channel: 6,
            }],
        )]
        .into_iter()
        .collect(),
        ..StubNetworkIntegration::default()
    };
    let mut input = b"\t\t".to_vec(); // Welcome -> UserNetwork
    input.push(b's'); // scan
    // Rows: username0 password1 confirm2 uid3 nic4/5 dhcp6 ipv6 7 static8
    // static addr9 gateway10 dns11 scan12 wifi13 ssid14 security15 psk16 connectivity17
    input.extend_from_slice(&downs(13));
    input.push(b' '); // select cafe
    input.extend_from_slice(&downs(3)); // -> Wi-Fi password row (16)
    input.extend_from_slice(b" ");
    input.extend_from_slice(b"WifiSecret77!");
    input.push(b'\r');
    input.push(b'q');
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    let outcome = run_tui_with_options(
        &mut core,
        &mut console,
        TuiOptions::default().with_network_integration(Box::new(integration)),
    )
    .unwrap();
    assert_eq!(outcome, TuiOutcome::Quit);
    assert!(console.output.contains("cafe"));
    assert!(console.output.contains("Wi-Fi network(s) found"));
    assert!(!console.output.contains("WifiSecret77!"));
    assert!(console.output.contains(&"*".repeat("WifiSecret77!".len())));
    assert_eq!(
        core.network.nic("wlan0").unwrap().wifi.as_ref().unwrap().ssid,
        "cafe"
    );
    assert!(core.secrets.wifi_password("wlan0").is_some());
    assert!(!core.config_nix_buf.contains("WifiSecret77!"));
    assert!(core.secrets_absent_from_nix());
}

#[test]
fn tui_remote_package_source_fields_update_core() {
    let mut core = new_core("remote");
    // Packages page is 5 tabs; package source is row 0.
    let mut input = vec![b'\t'; 5];
    input.push(b' '); // switch local -> remote
    input.extend_from_slice(&downs(1)); // row 1 remote endpoint
    input.push(b' ');
    input.extend_from_slice(b"https://packages.example/index\r");
    input.push(b'q');
    let mut console = ScriptedConsole::new(input).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert!(matches!(
        core.package_source.source,
        PackageSource::RemoteSignedIndex { .. }
    ));
    assert_eq!(
        core.package_source.source,
        PackageSource::RemoteSignedIndex {
            endpoint: "https://packages.example/index".to_owned()
        }
    );
    assert!(console.output.contains("remote signed index"));
}
