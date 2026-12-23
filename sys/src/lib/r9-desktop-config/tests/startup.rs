use r9_desktop_config::{
    CodecError, DesktopFile, DesktopSettings, ErrorCode, GeometryValue, LaunchMeta, StartupWindow,
    decode, encode, validate_startup_windows,
};

const CLASSIC: &[u8] = include_bytes!("../fixtures/classic-default.cfg");
const EXAMPLE: &[u8] = include_bytes!("../fixtures/example-dark.cfg");
const LEGACY: &[u8] = include_bytes!("../fixtures/legacy.cfg");

fn px(n: i64) -> GeometryValue {
    GeometryValue::Px(n)
}

fn text(s: &str) -> GeometryValue {
    GeometryValue::Text(s.to_string())
}

fn window() -> StartupWindow {
    StartupWindow {
        command: "acme".into(),
        x: text("left+4"),
        y: text("top+6"),
        width: text("50%"),
        height: text("full-10"),
        label: Some("term".into()),
        workspace: 0,
    }
}

fn error_code(win: StartupWindow) -> (ErrorCode, String) {
    let err = validate_startup_windows(&[win]).unwrap_err();
    assert_eq!(err.code, ErrorCode::StartupWindow);
    (err.code, err.path)
}

#[test]
fn valid_boundaries_and_geometry_spellings_pass() {
    let windows = vec![
        StartupWindow {
            command: "a b".into(),
            x: text("left+16384"),
            y: text("top-16384"),
            width: text("full+16384"),
            height: text("full-16384"),
            label: Some("x".into()),
            workspace: 0,
        },
        StartupWindow {
            command: "x".repeat(256),
            x: text("center+0"),
            y: text("middle-0"),
            width: text("1%"),
            height: text("100%"),
            label: Some("l".repeat(64)),
            workspace: 64,
        },
        StartupWindow {
            command: "rc".into(),
            x: text("right-0"),
            y: text("bottom+0"),
            width: px(1),
            height: px(16384),
            label: None,
            workspace: 1,
        },
        StartupWindow {
            command: "é ü".into(),
            x: px(-16384),
            y: px(16384),
            width: text("100%"),
            height: text("full"),
            label: None,
            workspace: 63,
        },
        StartupWindow {
            command: "rc".into(),
            x: text("0%"),
            y: text("100%"),
            width: px(16384),
            height: px(1),
            label: None,
            workspace: 0,
        },
        StartupWindow {
            command: "rc".into(),
            x: text("10%"),
            y: text("99%"),
            width: text("99%"),
            height: text("1%"),
            label: None,
            workspace: 0,
        },
    ];
    validate_startup_windows(&windows).unwrap();

    let mut max = Vec::new();
    for i in 0..33 {
        let mut w = window();
        w.label = Some(format!("w{i}"));
        max.push(w);
    }
    let err = validate_startup_windows(&max).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (ErrorCode::StartupWindow, "startupWindows"));
}

#[test]
fn command_and_label_bounds_and_controls() {
    for command in ["", &"x".repeat(257), "a\tb", "a\nb", "a\x7fb", "a\0b"] {
        let mut w = window();
        w.command = command.to_string();
        let (_, path) = error_code(w);
        assert_eq!(path, "startupWindows[0].command", "{command:?}");
    }
    for label in [String::new(), "x".repeat(65), "a\tb".into(), "a\x7fb".into(), "a\0b".into()] {
        let mut w = window();
        w.label = Some(label);
        let (_, path) = error_code(w);
        assert_eq!(path, "startupWindows[0].label");
    }
    for workspace in [-1, 65, i64::MIN, i64::MAX] {
        let mut w = window();
        w.workspace = workspace;
        let (_, path) = error_code(w);
        assert_eq!(path, "startupWindows[0].workspace");
    }
    let mut w = window();
    w.label = None;
    validate_startup_windows(&[w]).unwrap();
}

#[test]
fn geometry_grammar_rejects_noncanonical_and_out_of_bounds() {
    let bad_x = [
        text(""),
        text("Left"),
        text("left+"),
        text("left+01"),
        text("left-00"),
        text("left++1"),
        text("left 1"),
        text("left+16385"),
        text("left-16385"),
        text("left+99999999999999999999"),
        text("101%"),
        text("01%"),
        text("001%"),
        text("100%%"),
        text("50"),
        text("middle"),
        px(-16385),
        px(16385),
        px(i64::MAX),
    ];
    for x in bad_x {
        let mut w = window();
        w.x = x;
        let (code, path) = error_code(w);
        assert_eq!((code, path.as_str()), (ErrorCode::StartupWindow, "startupWindows[0].x"));
    }
    let bad_y = [
        text(""),
        text("Top"),
        text("top+01"),
        text("top+16385"),
        text("top-16385"),
        text("101%"),
        text("01%"),
        text("left+1"),
        px(-16385),
        px(16385),
    ];
    for y in bad_y {
        let mut w = window();
        w.y = y;
        let (_, path) = error_code(w);
        assert_eq!(path, "startupWindows[0].y");
    }
    let bad_size = [
        text(""),
        text("0%"),
        text("00%"),
        text("01%"),
        text("101%"),
        text("100"),
        text("full+"),
        text("full+01"),
        text("full+16385"),
        text("full-16385"),
        text("Full"),
        text("50%%"),
        px(0),
        px(-1),
        px(16385),
        px(i64::MIN),
    ];
    for v in bad_size {
        let mut w = window();
        w.width = v.clone();
        let (_, path) = error_code(w);
        assert_eq!(path, "startupWindows[0].width");
        let mut w = window();
        w.height = v;
        let (_, path) = error_code(w);
        assert_eq!(path, "startupWindows[0].height");
    }
}

#[test]
fn first_failure_order_is_exact() {
    let mut invalid_all = window();
    invalid_all.command = String::new();
    invalid_all.x = text("bad");
    invalid_all.y = text("bad");
    invalid_all.width = px(0);
    invalid_all.height = px(0);
    invalid_all.label = Some(String::new());
    invalid_all.workspace = 99;

    let mut w = invalid_all.clone();
    w.command = "ok".into();
    assert_eq!(error_code(w).1, "startupWindows[0].x");
    let mut w = invalid_all.clone();
    w.command = "ok".into();
    w.x = px(0);
    assert_eq!(error_code(w).1, "startupWindows[0].y");
    let mut w = invalid_all.clone();
    w.command = "ok".into();
    w.x = px(0);
    w.y = px(0);
    assert_eq!(error_code(w).1, "startupWindows[0].width");
    let mut w = invalid_all.clone();
    w.command = "ok".into();
    w.x = px(0);
    w.y = px(0);
    w.width = px(1);
    assert_eq!(error_code(w).1, "startupWindows[0].height");
    let mut w = invalid_all.clone();
    w.command = "ok".into();
    w.x = px(0);
    w.y = px(0);
    w.width = px(1);
    w.height = px(1);
    assert_eq!(error_code(w).1, "startupWindows[0].label");
    let mut w = invalid_all.clone();
    w.command = "ok".into();
    w.x = px(0);
    w.y = px(0);
    w.width = px(1);
    w.height = px(1);
    w.label = None;
    assert_eq!(error_code(w).1, "startupWindows[0].workspace");

    let mut second = window();
    second.workspace = 65;
    let mut first = window();
    first.height = px(0);
    let err = validate_startup_windows(&[first, second]).unwrap_err();
    assert_eq!(err.path, "startupWindows[0].height");
    let mut second = window();
    second.workspace = 65;
    let err = validate_startup_windows(&[window(), second]).unwrap_err();
    assert_eq!(err.path, "startupWindows[1].workspace");
}

fn file_with(windows: Vec<StartupWindow>) -> DesktopFile {
    DesktopFile {
        launch: LaunchMeta {
            vdbar: true,
            workspaces: 4,
            autolaunch: vec!["acme".into()],
            startup_windows: windows,
        },
        settings: DesktopSettings::default(),
        legacy: false,
    }
}

fn text_of(f: &DesktopFile) -> String {
    String::from_utf8(encode(f).unwrap()).unwrap()
}

fn classic_with(find: &str, replace: &str) -> Vec<u8> {
    let s = std::str::from_utf8(CLASSIC).unwrap();
    assert!(s.contains(find), "{find}");
    s.replacen(find, replace, 1).into_bytes()
}

#[test]
fn wire_order_escaping_and_roundtrip() {
    let windows = vec![
        StartupWindow {
            command: "acme -a b%c=d".into(),
            x: text("left+4"),
            y: text("top-6"),
            width: text("50%"),
            height: text("full+10"),
            label: Some("my win%é".into()),
            workspace: 0,
        },
        StartupWindow {
            command: "rc".into(),
            x: px(-5),
            y: px(0),
            width: px(120),
            height: px(300),
            label: None,
            workspace: 3,
        },
    ];
    let f = file_with(windows);
    let bytes = encode(&f).unwrap();
    let s = String::from_utf8(bytes.clone()).unwrap();
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(
        &lines[..5],
        [
            "version=1",
            "vdbar=true",
            "workspaces=4",
            "autolaunch=acme",
            "startupWindow=command=acme%20-a%20b%25c=d x=left+4 y=top-6 width=50%25 height=full+10 label=my%20win%25é workspace=0",
        ]
    );
    assert_eq!(
        lines[5],
        "startupWindow=command=rc x=-5 y=0 width=120 height=300 label= workspace=3"
    );
    assert!(lines[6].starts_with("background.fit="), "{s}");
    assert_eq!(lines.len(), 1 + 2 + 1 + 2 + 25);
    assert_eq!(decode(&bytes).unwrap(), f);

    let mut unicode = window();
    unicode.command = "café über".into();
    unicode.label = Some("é".into());
    let f = file_with(vec![unicode]);
    let bytes = encode(&f).unwrap();
    let s = String::from_utf8(bytes.clone()).unwrap();
    assert!(s.contains("startupWindow=command=café%20über "));
    assert!(s.contains(" label=é workspace=0\n"));
    assert_eq!(decode(&bytes).unwrap(), f);

    let mut rc = window();
    rc.command = "rc".into();
    rc.label = None;
    let f = file_with(vec![rc]);
    assert_eq!(decode(&encode(&f).unwrap()).unwrap(), f);
}

#[test]
fn startup_windows_omitted_when_empty_and_fixtures_byte_identical() {
    let f = file_with(vec![]);
    assert_eq!(encode(&f).unwrap(), CLASSIC);
    let s = text_of(&f);
    assert!(!s.contains("startupWindow"));
    for bytes in [CLASSIC, EXAMPLE, LEGACY] {
        let decoded = decode(bytes).unwrap();
        assert!(decoded.launch.startup_windows.is_empty());
        assert_eq!(encode(&decoded).unwrap(), bytes);
    }
    assert_eq!(text_of(&file_with(vec![window()])).matches("startupWindow=").count(), 1);
}

#[test]
fn legacy_rejects_startup_windows() {
    assert_eq!(
        decode(b"vdbar=true\nworkspaces=4\nstartupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=0\n"),
        Err(CodecError::UnknownKey { line: 3, key: "startupWindow".into() })
    );
    let mut legacy = DesktopFile {
        launch: LaunchMeta {
            vdbar: true,
            workspaces: 4,
            autolaunch: vec![],
            startup_windows: vec![window()],
        },
        settings: DesktopSettings::default(),
        legacy: true,
    };
    assert_eq!(encode(&legacy), Err(CodecError::LegacyCustomized));
    legacy.launch.startup_windows.clear();
    assert!(encode(&legacy).is_ok());
}

#[test]
fn malformed_startup_window_lines_are_bad_value() {
    let cases = [
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label=\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=0 extra\n",
        "startupWindow=command=rc y=0 x=0 width=1 height=1 label= workspace=0\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 workspace=0\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label workspace=0\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=01\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=+1\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=-0\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=x\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=99999999999999999999\n",
        "startupWindow=command=a%zz x=0 y=0 width=1 height=1 label= workspace=0\n",
        "startupWindow=command=a%0a x=0 y=0 width=1 height=1 label= workspace=0\n",
        "startupWindow=command=a%41 x=0 y=0 width=1 height=1 label= workspace=0\n",
        "startupWindow=command=a x=left%2 y=0 width=1 height=1 label= workspace=0\n",
        "startupWindow=command=a x=0 y=0 width=1 height=1 label=%zz workspace=0\n",
        "startupWindow=command=a\tb x=0 y=0 width=1 height=1 label= workspace=0\n",
        "startupWindow=command=\n",
        "startupWindow=\n",
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=0 \n",
    ];
    for case in cases {
        let bytes = classic_with("autolaunch=acme\n", &format!("autolaunch=acme\n{case}"));
        match decode(&bytes) {
            Err(CodecError::BadValue { line, key }) => {
                assert_eq!(line, 5, "{case:?}");
                assert_eq!(key, "startupWindow", "{case:?}");
            }
            other => panic!("{case:?}: {other:?}"),
        }
    }
}

#[test]
fn decoded_startup_windows_are_revalidated_after_settings() {
    let valid_prefix = "startupWindow=command=rc x=left+1 y=top+1 width=10%25 height=full label= workspace=0\n";
    let invalid = |startup: &str, path: &str| {
        let bytes = classic_with("autolaunch=acme\n", &format!("autolaunch=acme\n{startup}"));
        match decode(&bytes) {
            Err(CodecError::Invalid(err)) => {
                assert_eq!((err.code, err.path.as_str()), (ErrorCode::StartupWindow, path));
            }
            other => panic!("{startup:?}: {other:?}"),
        }
    };
    invalid(
        "startupWindow=command=rc x=left+16385 y=0 width=1 height=1 label= workspace=0\n",
        "startupWindows[0].x",
    );
    invalid(
        "startupWindow=command=rc x=0 y=middle+16385 width=1 height=1 label= workspace=0\n",
        "startupWindows[0].y",
    );
    invalid(
        "startupWindow=command=rc x=0 y=0 width=0%25 height=1 label= workspace=0\n",
        "startupWindows[0].width",
    );
    invalid(
        "startupWindow=command=rc x=0 y=0 width=1 height=full+16385 label= workspace=0\n",
        "startupWindows[0].height",
    );
    invalid(
        "startupWindow=command= x=0 y=0 width=1 height=1 label= workspace=0\n",
        "startupWindows[0].command",
    );
    invalid(
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label= workspace=65\n",
        "startupWindows[0].workspace",
    );
    invalid(
        "startupWindow=command=rc x=0 y=0 width=1 height=1 label=%00 workspace=0\n",
        "startupWindows[0].label",
    );
    let valid = classic_with("autolaunch=acme\n", &format!("autolaunch=acme\n{valid_prefix}"));
    let decoded = decode(&valid).unwrap();
    assert_eq!(decoded.launch.startup_windows.len(), 1);
    assert_eq!(decoded.launch.startup_windows[0].workspace, 0);

    // Settings rows 1-24 win over startup rows 25+.
    let both = classic_with(
        "borderWidth=4",
        "borderWidth=17\nstartupWindow=command=rc x=bad y=0 width=1 height=1 label= workspace=99",
    );
    match decode(&both) {
        Err(CodecError::Invalid(err)) => {
            assert_eq!((err.code, err.path.as_str()), (ErrorCode::Border, "theme.borderWidth"));
        }
        other => panic!("{other:?}"),
    }
    // Length row wins over entry rows.
    let mut many = String::from("autolaunch=acme\n");
    for i in 0..33 {
        many.push_str(&format!(
            "startupWindow=command=w{i} x=bad y=0 width=1 height=1 label= workspace=0\n"
        ));
    }
    let bytes = classic_with("autolaunch=acme\n", &many);
    match decode(&bytes) {
        Err(CodecError::Invalid(err)) => {
            assert_eq!((err.code, err.path.as_str()), (ErrorCode::StartupWindow, "startupWindows"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn encode_revalidates_startup_windows_after_settings() {
    let mut f = file_with(vec![StartupWindow { x: text("bad"), ..window() }]);
    match encode(&f) {
        Err(CodecError::Invalid(err)) => {
            assert_eq!((err.code, err.path.as_str()), (ErrorCode::StartupWindow, "startupWindows[0].x"));
        }
        other => panic!("{other:?}"),
    }
    f.settings.theme.border_width = 99;
    match encode(&f) {
        Err(CodecError::Invalid(err)) => {
            assert_eq!(err.path, "theme.borderWidth");
        }
        other => panic!("{other:?}"),
    }
    let mut many = Vec::new();
    for i in 0..33 {
        let mut w = window();
        w.label = Some(format!("w{i}"));
        many.push(w);
    }
    match encode(&file_with(many)) {
        Err(CodecError::Invalid(err)) => assert_eq!(err.path, "startupWindows"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn wire_accepts_startup_lines_anywhere_in_v1_and_keeps_order() {
    let first = "startupWindow=command=one x=0 y=0 width=1 height=1 label= workspace=0\n";
    let second = "startupWindow=command=two x=0 y=0 width=1 height=1 label= workspace=0\n";
    let bytes = classic_with(
        "theme.preset=plan9-classic\n",
        &format!("theme.preset=plan9-classic\n{first}{second}"),
    );
    let decoded = decode(&bytes).unwrap();
    let cmds: Vec<&str> =
        decoded.launch.startup_windows.iter().map(|w| w.command.as_str()).collect();
    assert_eq!(cmds, ["one", "two"]);
    let reencoded = text_of(&decoded);
    let pos_first = reencoded.find("startupWindow=command=one").unwrap();
    let pos_second = reencoded.find("startupWindow=command=two").unwrap();
    let pos_scalar = reencoded.find("background.fit=").unwrap();
    assert!(pos_first < pos_second && pos_second < pos_scalar);
}

#[test]
fn gen0000_installer_fixture_decodes_to_the_full_screen_startup_window() {
    const GEN0000: &[u8] = include_bytes!("../fixtures/gen-0000-installer.cfg");
    let file = decode(GEN0000).expect("decode gen-0000 installer config");
    assert!(!file.legacy);
    assert!(!file.launch.vdbar);
    assert_eq!(file.launch.workspaces, 1);
    assert!(file.launch.autolaunch.is_empty());
    assert_eq!(file.launch.startup_windows.len(), 1);
    let window = &file.launch.startup_windows[0];
    // The shell runs the installer through the rcmain window-shell hook
    // (rio_window_prog=inst, label installer), not rio's SendInput.
    assert_eq!(window.command, "rc");
    assert_eq!(window.x, text("left+0"));
    assert_eq!(window.y, text("top+0"));
    assert_eq!(window.width, text("full"));
    assert_eq!(window.height, text("full"));
    assert_eq!(window.label.as_deref(), Some("installer"));
    assert_eq!(window.workspace, 0);
    assert_eq!(encode(&file).expect("re-encode"), GEN0000);
}
