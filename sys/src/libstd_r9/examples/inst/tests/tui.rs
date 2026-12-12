use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use inst::tui::{
    Key, KeyDecoder, RawConsGuard, RUNE_DOWN, RUNE_LEFT, RUNE_RIGHT, RUNE_UP, ScriptedConsole,
    TuiOutcome, run_tui,
};
use inst::wizard::{GIB, HardwareInventory, ProbedDisk, TopologyChoice, WizardCore};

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
        disks: vec![ProbedDisk {
            dev_dir: "/dev/nvme0n1".to_owned(),
            model: "Test NVMe".to_owned(),
            total_bytes: 32 * GIB,
            sector_size: 4096,
        }],
        ..HardwareInventory::default()
    }
}

#[test]
fn tab_navigation_reaches_commit_and_commits_a_valid_preset() {
    let mut core = WizardCore::new(inventory(), std::env::temp_dir().join("r9-inst-tui-commit"));
    let mut console = ScriptedConsole::new(b"\t\t\t\t\t ".to_vec()).with_chunk_size(1);
    let outcome = run_tui(&mut core, &mut console).unwrap();
    assert_eq!(outcome, TuiOutcome::Committed);
    assert!(console.output.contains("Topology"));
    assert!(console.output.contains("Commit"));
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
}

#[test]
fn q_quits_without_touching_validation() {
    let mut core = WizardCore::new(inventory(), std::env::temp_dir().join("r9-inst-tui-quit"));
    let mut console = ScriptedConsole::new(b"q".to_vec());
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
}

#[test]
fn role_toggle_and_storage_hotkeys_mutate_the_core() {
    let mut core = WizardCore::new(inventory(), std::env::temp_dir().join("r9-inst-tui-roles"));
    let before = core.roles.venti;
    // n: Topology -> Identity, n: Identity -> Roles, Space toggles the first row.
    let mut console = ScriptedConsole::new(b"nn q".to_vec());
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_ne!(core.roles.venti, before);

    let mut core = WizardCore::new(inventory(), std::env::temp_dir().join("r9-inst-tui-storage"));
    let before = core.ephemeral_diskless;
    // Four tabs reach Storage; 'e' flips ram-ephemeral, then quit.
    let mut console = ScriptedConsole::new(b"\t\t\teq".to_vec());
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_ne!(core.ephemeral_diskless, before);
}

#[test]
fn identity_editor_accepts_a_typed_sysname() {
    let mut core = WizardCore::new(inventory(), std::env::temp_dir().join("r9-inst-tui-edit"));
    // Topology -> Identity, Space opens the sysname field, type, Enter, quit.
    let mut console = ScriptedConsole::new(b"\t gpu04\rq".to_vec()).with_chunk_size(1);
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_eq!(core.sysname, "gpu04");
    assert!(core.last_validation.is_ok(), "{:?}", core.last_validation);
}

#[test]
fn topology_selection_applies_a_preset() {
    let mut core = WizardCore::new(inventory(), std::env::temp_dir().join("r9-inst-tui-topo"));
    // Down, Down selects the third topology (join), Space applies it, quit.
    let mut console = ScriptedConsole::new(b"\x1b[B\x1b[B q".to_vec());
    assert_eq!(run_tui(&mut core, &mut console).unwrap(), TuiOutcome::Quit);
    assert_eq!(core.topology, TopologyChoice::JoinExistingDomain);
    assert_eq!(core.sysname, "node01");
}
