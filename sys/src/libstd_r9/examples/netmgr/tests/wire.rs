//! Contract A and Contract B wire parser/formatter tests.

use netmgr::wire::*;

#[test]
fn contract_a_escape_unescape_roundtrip_and_canonical_rules() {
    let values = [
        "plain",
        "my net",
        "100% legit",
        "O'Reilly's Wi-Fi",
        "Caf\u{00e9} \u{2603}",
        "tab\there",
        "line\nbreak",
        "cr\rbyte",
        "del\u{7f}",
        " leading and trailing ",
        "mixed % ' \u{00e9}\t\u{7f}",
    ];
    for value in values {
        let escaped = escape_wifi_value(value);
        let _ = escaped.is_ascii();
        assert_eq!(unescape_wifi_value(&escaped).unwrap(), value, "{value:?}");
    }
    assert_eq!(escape_wifi_value("Caf\u{00e9} Net"), "Caf\u{00e9}%20Net");
    assert_eq!(escape_wifi_value("a%b"), "a%25b");
    assert_eq!(escape_wifi_value("a\nb"), "a%0Ab");
    assert_eq!(escape_wifi_value("a\u{7f}b"), "a%7Fb");
    assert_eq!(escape_wifi_value("'quote'"), "'quote'");
    // Non-canonical or dangerous decodings are rejected.
    for bad in [
        "%41",
        "%2f",
        "%",
        "%2",
        "%GG",
        "bad\nvalue",
        "bad\tvalue",
        "bad\u{7f}value",
        "%FF",
        "%C3%28",
    ] {
        assert!(unescape_wifi_value(bad).is_err(), "{bad:?} should fail");
    }
}

#[test]
fn wifistatus_parses_exact_seven_lines_and_formats_roundtrip() {
    let status = WifiStatus {
        state: WifiState::Connected,
        essid: "Cafe Net 50%".to_string(),
        bssid: "aa:bb:cc:dd:ee:ff".to_string(),
        rssi: -57,
        channel: 11,
        security: WifiSecurity::Wpa2,
        link_up: true,
    };
    let wire = format_wifi_status(&status);
    let lines: Vec<&str> = wire.lines().collect();
    assert_eq!(lines.len(), 7);
    assert_eq!(
        lines,
        vec![
            "state=connected",
            "essid=Cafe%20Net%2050%25",
            "bssid=aa:bb:cc:dd:ee:ff",
            "rssi=-57",
            "channel=11",
            "security=wpa2",
            "link=up",
        ]
    );
    assert!(wire.ends_with('\n'));
    assert_eq!(parse_wifi_status(&wire).unwrap(), status);

    let disconnected = "\
state=disconnected
essid=
bssid=
rssi=0
channel=0
security=open
link=down
";
    let parsed = parse_wifi_status(disconnected).unwrap();
    assert_eq!(parsed.state, WifiState::Disconnected);
    assert_eq!(parsed.essid, "");
    assert_eq!(parsed.bssid, "");
    assert_eq!(parsed.rssi, 0);
    assert_eq!(parsed.channel, 0);
    assert_eq!(parsed.security, WifiSecurity::Open);
    assert!(!parsed.link_up);
}

#[test]
fn wifistatus_rejects_malformed_shapes() {
    let valid = "\
state=scanning
essid=x
bssid=
rssi=-40
channel=6
security=wpa3
link=down
";
    assert_eq!(parse_wifi_status(valid).unwrap().state, WifiState::Scanning);
    assert_eq!(parse_wifi_status(valid).unwrap().security, WifiSecurity::Wpa3);
    // Missing line.
    assert!(parse_wifi_status("state=disconnected\n").is_err());
    // Extra line.
    assert!(parse_wifi_status(&format!("{valid}extra=1\n")).is_err());
    // Reordered keys.
    assert!(
        parse_wifi_status(&valid.replace("rssi=-40\nchannel=6", "channel=6\nrssi=-40")).is_err()
    );
    // Bad values.
    assert!(parse_wifi_status(&valid.replace("state=scanning", "state=bogus")).is_err());
    assert!(parse_wifi_status(&valid.replace("rssi=-40", "rssi=abc")).is_err());
    assert!(parse_wifi_status(&valid.replace("channel=6", "channel=-1")).is_err());
    assert!(parse_wifi_status(&valid.replace("security=wpa3", "security=wep")).is_err());
    assert!(parse_wifi_status(&valid.replace("link=down", "link=sideways")).is_err());
    assert!(parse_wifi_status(&valid.replace("bssid=", "bssid=AA:BB")).is_err());
    assert!(parse_wifi_status(&valid.replace("essid=x", "essid=bad%41")).is_err());
}

#[test]
fn wifiscan_parses_tab_lines_preserves_order_and_roundtrips() {
    assert_eq_empty(&parse_wifi_scan("").unwrap());
    let entries = vec![
        ScanEntry {
            essid: "first net".to_string(),
            bssid: "aa:bb:cc:dd:ee:01".to_string(),
            rssi: -45,
            channel: 6,
            security: WifiSecurity::Wpa2,
            connected: true,
        },
        ScanEntry {
            essid: "tab\there".to_string(),
            bssid: "aa:bb:cc:dd:ee:02".to_string(),
            rssi: -60,
            channel: 1,
            security: WifiSecurity::Open,
            connected: false,
        },
        ScanEntry {
            essid: "Caf\u{00e9}".to_string(),
            bssid: "aa:bb:cc:dd:ee:03".to_string(),
            rssi: -80,
            channel: 11,
            security: WifiSecurity::Wpa3,
            connected: false,
        },
    ];
    let wire = format_wifi_scan(&entries);
    assert_eq!(wire.lines().count(), 3);
    assert!(wire.contains("first%20net\taa:bb:cc:dd:ee:01\t-45\t6\twpa2\t1"));
    assert!(wire.contains("tab%09here\taa:bb:cc:dd:ee:02\t-60\t1\topen\t0"));
    let parsed = parse_wifi_scan(&wire).unwrap();
    assert_eq!(parsed, entries);
}

fn assert_eq_empty(entries: &[ScanEntry]) {
    assert!(entries.is_empty());
}

#[test]
fn wifiscan_rejects_malformed_lines() {
    let good = "net\taa:bb:cc:dd:ee:01\t-50\t6\twpa2\t0\n";
    assert_eq!(parse_wifi_scan(good).unwrap().len(), 1);
    assert!(parse_wifi_scan("net\t-50\t6\twpa2\t0\n").is_err());
    assert!(parse_wifi_scan("net\taa:bb:cc:dd:ee:01\t-50\t6\twpa2\t2\n").is_err());
    assert!(parse_wifi_scan("net\taa:bb:cc:dd:ee:01\t-50\t6\twep\t0\n").is_err());
    assert!(parse_wifi_scan("net\taa:bb:cc:dd:ee:01\tbad\t6\twpa2\t0\n").is_err());
    assert!(parse_wifi_scan("net\taa:bb:cc:dd:ee:01\t-50\tx\topen\t0\n").is_err());
    assert!(parse_wifi_scan("net\taa:bb:cc:dd:ee:01\t-50\t6\topen\t0\n\n").is_err());
    assert!(parse_wifi_scan("bad%41\taa:bb:cc:dd:ee:01\t-50\t6\topen\t0\n").is_err());
}

#[test]
fn wifictl_verbs_escape_and_format_lf_terminated_lines() {
    assert_eq!(format_wifictl_scan(), "scan\n");
    assert_eq!(format_wifictl_disconnect(), "disconnect\n");

    let line =
        format_wifictl_connect("Cafe Net 100%", WifiSecurity::Wpa2, Some("p@ss 'word'\t\u{00e9}"))
            .unwrap();
    assert!(line.ends_with('\n'));
    assert_eq!(
        line,
        "connect essid=Cafe%20Net%20100%25 security=wpa2 psk=p@ss%20'word'%09\u{00e9}\n"
    );

    let open = format_wifictl_connect("guest", WifiSecurity::Open, None).unwrap();
    assert_eq!(open, "connect essid=guest security=open\n");
    assert!(format_wifictl_connect("guest", WifiSecurity::Open, Some("x")).is_err());
    assert!(format_wifictl_connect("locked", WifiSecurity::Wpa2, None).is_err());
    assert!(format_wifictl_connect("locked", WifiSecurity::Wpa3, Some("")).is_err());
    assert!(format_wifictl_connect("", WifiSecurity::Open, None).is_err());
}

#[test]
fn contract_b_key_and_control_lines_use_plan9_quoting() {
    let line = format_key_ctl_line("Cafe 'Net' 50%", "p a s s 'q' \u{00e9}").unwrap();
    assert!(line.ends_with('\n'));
    assert!(
        line.starts_with(
            "key proto=pass service=wifi essid='Cafe ''Net'' 50%' user=wifi !password="
        )
    );
    assert!(line.contains("!password='p a s s ''q'' \u{00e9}'\n"));

    let plain = format_key_ctl_line("simple", "secret").unwrap();
    assert_eq!(plain, "key proto=pass service=wifi essid=simple user=wifi !password=secret\n");

    let del = format_delkey_ctl_line("Cafe 'Net' 50%").unwrap();
    assert_eq!(del, "delkey proto=pass service=wifi essid='Cafe ''Net'' 50%'\n");
    assert_eq!(
        format_rpc_start("my net").unwrap(),
        "start proto=pass service=wifi essid='my net' user=wifi"
    );
    assert_eq!(format_rpc_read(), "read");

    let masked = format_ctl_list_line("my net").unwrap();
    assert_eq!(masked, "key proto=pass service=wifi essid='my net' user=wifi !password?\n");
    assert!(!masked.contains("secret"));

    for bad in ["", "bad\nssid", "bad\r", "bad\0", "bad\t", "del\u{7f}"] {
        assert!(format_key_ctl_line(bad, "secret").is_err(), "essid {bad:?}");
        assert!(format_key_ctl_line("valid", bad).is_err(), "secret {bad:?}");
        assert!(format_delkey_ctl_line(bad).is_err());
        assert!(format_rpc_start(bad).is_err());
    }
}

#[test]
fn ctl_listing_parses_quoted_tokens_and_masks_secrets() {
    let listing = "\
# comment
key proto=pass service=wifi essid='Cafe ''Net'' 50%' user=wifi !password?
key proto=pass service=wifi essid=simple user=wifi !password?
key proto=pass service=wifi essid=Caf\u{00e9} user=wifi !password?
key proto=pass service=wifi essid='spaced ssid' user=wifi !password?
key proto=pass service=wifi essid=simple user=wifi !password?
key proto=p9sk1 dom=example user=glenda !password?
key proto=pass service=wifi essid=nopass user=wifi
key proto=pass service=wifi essid=withsecret user=wifi !password=leaked
key proto=pass service=wifi essid='' user=wifi !password?
key proto=pass service=wifi essid=malformed' !password?
";
    let saved = parse_saved_essids(listing);
    assert_eq!(
        saved,
        vec![
            "Cafe 'Net' 50%".to_string(),
            "simple".to_string(),
            "Caf\u{00e9}".to_string(),
            "spaced ssid".to_string(),
        ]
    );
    let keys = parse_ctl_keys("key proto=pass service=wifi essid='my net' user=wifi !password?\n");
    assert_eq!(keys.len(), 1);
    assert!(keys[0].is_wifi_pass());
    assert_eq!(keys[0].get("essid"), Some("my net"));
    assert!(keys[0].has_private_masked("!password"));
    assert_eq!(keys[0].private_masked, vec!["!password".to_string()]);
    // A line carrying an unmasked secret is not a masked listing key.
    let unmasked =
        parse_ctl_line("key proto=pass service=wifi essid=x user=wifi !password=secret").unwrap();
    assert!(!unmasked.is_wifi_pass());
    assert!(unmasked.private_masked.is_empty());
    assert!(parse_ctl_line("not a key line").is_none());
}

#[test]
fn rpc_replies_parse_exact_and_alternate_shapes() {
    assert_eq!(parse_rpc_start_reply("ok"), Ok(()));
    assert_eq!(parse_rpc_start_reply("ok\n"), Ok(()));
    assert!(parse_rpc_start_reply("error no key").unwrap_err().contains("error"));
    assert!(
        parse_rpc_start_reply("needkey proto=pass service=wifi").unwrap_err().contains("needkey")
    );
    assert!(parse_rpc_start_reply("garbage").is_err());

    let secret = parse_rpc_read_reply("ok wifi 's3cr et'").unwrap();
    assert_eq!(secret.expose(), "s3cr et");
    assert_eq!(parse_rpc_read_reply("ok wifi simple").unwrap().expose(), "simple");
    assert_eq!(parse_rpc_read_reply("ok wifi 'don''t stop'").unwrap().expose(), "don't stop");
    assert_eq!(parse_rpc_read_reply("ok user=wifi 'pass word'").unwrap().expose(), "pass word");
    assert_eq!(parse_rpc_read_reply("ok user='a b' 'pass word'").unwrap().expose(), "pass word");
    assert_eq!(
        parse_rpc_read_reply("ok wifi 'Caf\u{00e9} pass'").unwrap().expose(),
        "Caf\u{00e9} pass"
    );
    assert!(parse_rpc_read_reply("error permission denied").is_err());
    assert!(parse_rpc_read_reply("needkey password?").is_err());
    assert!(parse_rpc_read_reply("ok").is_err());
    assert!(parse_rpc_read_reply("ok wifi").is_err());
    assert!(parse_rpc_read_reply("ok wifi ''").is_err());
    assert!(parse_rpc_read_reply("ok wifi 'unterminated").is_err());
    assert!(parse_rpc_read_reply("toosmall 100").is_err());

    let debug = format!("{secret:?}");
    assert_eq!(debug, "SecretString(***)");
    assert!(!debug.contains("s3cr"));
}
