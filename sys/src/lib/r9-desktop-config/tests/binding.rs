use r9_desktop_config::{
    BindingSyntaxError as E, Buttons, ErrorCode, MAX_BINDINGS, Modifiers, MouseBinding, Trigger,
    parse_list,
};

const MODS: [(&str, u8); 4] = [("ctrl", 1), ("alt", 2), ("shift", 4), ("meta", 8)];
const BTNS: [(&str, u8); 3] = [("left", 1), ("middle", 2), ("right", 4)];

fn trigger_text(m: u8, b: u8) -> String {
    let mut parts: Vec<&str> =
        MODS.iter().filter(|(_, bit)| m & bit != 0).map(|(n, _)| *n).collect();
    parts.extend(BTNS.iter().filter(|(_, bit)| b & bit != 0).map(|(n, _)| *n));
    parts.join("+")
}

fn targets() -> Vec<(String, u8)> {
    let mut out = Vec::new();
    for mask in 1u8..=7 {
        let names: Vec<String> =
            (0..3).filter(|i| mask & (1 << i) != 0).map(|i| format!("button{}", i + 1)).collect();
        out.push((names.join("+"), mask));
    }
    for (alias, mask) in
        [("middle", 2), ("exec", 2), ("plumb", 4), ("cut", 3), ("snarf", 3), ("paste", 5)]
    {
        out.push((alias.to_string(), mask));
    }
    out
}

#[test]
fn trigger_set_is_finite_and_complete() {
    assert_eq!(Trigger::ALL.len(), MAX_BINDINGS);
    let mut seen = std::collections::BTreeSet::new();
    for t in Trigger::ALL {
        assert!(t.modifiers.0 <= Modifiers::MASK);
        assert!(t.buttons.0 >= 1 && t.buttons.0 <= Buttons::MASK);
        assert!(seen.insert(t));
    }
    let sorted: Vec<Trigger> = seen.into_iter().collect();
    assert_eq!(sorted, Trigger::ALL.to_vec());
}

#[test]
fn all_triggers_times_all_targets_parse() {
    let mut count = 0;
    for m in 0u8..16 {
        for b in 1u8..=7 {
            let trig = trigger_text(m, b);
            for (target, mask) in targets() {
                let raw = format!("{trig}={target}");
                let parsed = MouseBinding::parse(&raw).unwrap_or_else(|e| panic!("{raw}: {e:?}"));
                assert_eq!(parsed.raw, raw);
                assert_eq!(
                    parsed.trigger,
                    Trigger { modifiers: Modifiers(m), buttons: Buttons(b) }
                );
                assert_eq!(parsed.target, Buttons(mask));
                assert_eq!(parsed.trigger.to_string(), trig);
                let canon = parsed.canonical();
                let reparsed = MouseBinding::parse(&canon).unwrap();
                assert_eq!((reparsed.trigger, reparsed.target), (parsed.trigger, parsed.target));
                count += 1;
            }
        }
    }
    assert_eq!(count, 112 * 13);
}

#[test]
fn target_formatting_is_numeric_order() {
    assert_eq!(Buttons(1).target_string(), "button1");
    assert_eq!(Buttons(5).target_string(), "button1+button3");
    assert_eq!(Buttons(7).target_string(), "button1+button2+button3");
    assert_eq!(
        MouseBinding::parse("shift+right=cut").unwrap().canonical(),
        "shift+right=button1+button2"
    );
}

#[test]
fn malformed_bindings_are_classified() {
    let cases: &[(&str, E)] = &[
        ("left", E::MissingEquals),
        ("", E::MissingEquals),
        ("Left=button1", E::UnknownToken("Left".into())),
        (" left=button1", E::UnknownToken(" left".into())),
        ("left=button1 ", E::UnknownToken("button1 ".into())),
        ("super+left=button1", E::UnknownToken("super".into())),
        ("button1=button1", E::UnknownToken("button1".into())),
        ("left=left", E::UnknownToken("left".into())),
        ("left=cut+button3", E::UnknownToken("cut".into())),
        ("left=button1+paste", E::UnknownToken("paste".into())),
        ("ctrl++left=button1", E::UnknownToken("".into())),
        ("+left=button1", E::UnknownToken("".into())),
        ("left=button1+", E::UnknownToken("".into())),
        ("left=button1=x", E::UnknownToken("button1=x".into())),
        ("ctrl+ctrl+left=button1", E::RepeatedToken("ctrl".into())),
        ("left+left=button1", E::RepeatedToken("left".into())),
        ("left=button1+button1", E::RepeatedToken("button1".into())),
        ("alt+ctrl+left=button1", E::NonCanonicalOrder),
        ("meta+shift+left=button1", E::NonCanonicalOrder),
        ("left+ctrl=button1", E::NonCanonicalOrder),
        ("right+left=button1", E::NonCanonicalOrder),
        ("left=button2+button1", E::NonCanonicalOrder),
        ("ctrl=button1", E::NoButton),
        ("=button1", E::NoButton),
        ("ctrl+alt+shift+meta=button1", E::NoButton),
        ("left=", E::EmptyTarget),
        ("wheelup=button1", E::WheelToken),
        ("ctrl+wheeldown=button2", E::WheelToken),
        ("left=wheelup", E::WheelToken),
        ("left=button4", E::WheelToken),
        ("left=button1+button5", E::WheelToken),
        ("scrollup=button1", E::WheelToken),
        ("wheel=button1", E::WheelToken),
    ];
    for (raw, want) in cases {
        assert_eq!(
            MouseBinding::parse(raw).as_ref().map_err(Clone::clone).err(),
            Some(want.clone()),
            "{raw:?}"
        );
        assert!(!want.to_string().is_empty());
    }
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn list_keeps_order() {
    let parsed = parse_list(&list(&["right=button1", "left=button3"])).unwrap();
    assert_eq!(parsed[0].raw, "right=button1");
    assert_eq!(parsed[1].raw, "left=button3");
    assert!(parse_list(&[]).unwrap().is_empty());
}

#[test]
fn list_syntax_error_reports_index() {
    let err = parse_list(&list(&["left=button1", "right=button2", "ctrl=button1"])).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (ErrorCode::Binding, "input.mouse.bindings[2]"));
}

#[test]
fn list_conflicts_at_later_index() {
    let err = parse_list(&list(&["left=button1", "right=button1", "left=button2"])).unwrap_err();
    assert_eq!(
        (err.code, err.path.as_str()),
        (ErrorCode::BindingConflict, "input.mouse.bindings[2]")
    );
    let err = parse_list(&list(&["left=button1", "left=button1"])).unwrap_err();
    assert_eq!(
        (err.code, err.path.as_str()),
        (ErrorCode::BindingConflict, "input.mouse.bindings[1]")
    );
    let err = parse_list(&list(&["shift+right=cut", "shift+right=button1+button2"])).unwrap_err();
    assert_eq!(err.code, ErrorCode::BindingConflict);
}

#[test]
fn list_syntax_beats_earlier_conflict() {
    let err = parse_list(&list(&["left=button1", "left=button2", "bogus"])).unwrap_err();
    assert_eq!((err.code, err.path.as_str()), (ErrorCode::Binding, "input.mouse.bindings[2]"));
}

#[test]
fn full_trigger_set_is_accepted_and_one_more_conflicts() {
    let mut all: Vec<String> = Trigger::ALL.iter().map(|t| format!("{t}=button1")).collect();
    assert_eq!(parse_list(&all).unwrap().len(), 112);
    all.push("left=button2".into());
    let err = parse_list(&all).unwrap_err();
    assert_eq!(
        (err.code, err.path.as_str()),
        (ErrorCode::BindingConflict, "input.mouse.bindings[112]")
    );
}
