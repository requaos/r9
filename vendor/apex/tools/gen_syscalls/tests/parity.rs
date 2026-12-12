//! Parity pins: the generator's table against Harvey's sys.h and r9's two
//! dispatchers, plus a byte-for-byte `--check` of the committed outputs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use r9_apex_gen_syscalls::{
    check_outputs, default_root, generate, number_of, parse_sys_h, validate_table, Stub,
    HARVEY_SYS_H, STUBS,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(4)
        .expect("crate is below vendor/apex/tools/gen_syscalls")
        .to_path_buf()
}

fn harvey_sys_h() -> String {
    std::fs::read_to_string(repo_root().join("vendor/apex/sys/harvey_sys.h"))
        .expect("vendored Harvey sys.h")
}

fn r9_consts(arch: &str) -> BTreeMap<String, u64> {
    let path = repo_root().join(arch).join("src/syscall.rs");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut table = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("const ") else {
            continue;
        };
        let Some((name, rest)) = rest.split_once(':') else {
            continue;
        };
        let Some((_, value)) = rest.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_end_matches(';').trim();
        let Ok(number) = value.parse::<u64>() else {
            continue;
        };
        let name = name.trim();
        if !HARVEY_SYS_H.iter().any(|(sys_name, _)| *sys_name == normalized(name)) {
            continue;
        }
        table.insert(name.to_string(), number);
    }
    assert!(!table.is_empty(), "{} has no syscall consts", path.display());
    table
}

fn normalized(name: &str) -> &str {
    match name {
        "WSTAT_" => "_WSTAT",
        "FWSTAT_" => "_FWSTAT",
        other => other,
    }
}

#[test]
fn sys_h_is_the_frozen_harvey_table() {
    let entries = parse_sys_h(&harvey_sys_h()).unwrap();
    validate_table(&entries).unwrap();
    assert_eq!(entries.len(), 53);
    assert_eq!(entries.first().unwrap().name, "SYSR1");
    assert_eq!(entries.last().unwrap().name, "NMOUNT");
    assert_eq!(entries.last().unwrap().number, 54);
}

#[test]
fn named_calls_match_harvey_numbers() {
    let entries = parse_sys_h(&harvey_sys_h()).unwrap();
    for (name, expected) in [
        ("SEGATTACH", 30),
        ("SEGDETACH", 31),
        ("SEGFREE", 32),
        ("OPEN", 14),
        ("PREAD", 50),
        ("PWRITE", 51),
        ("RFORK", 19),
        ("EXITS", 8),
        ("MOUNT", 46),
        ("FVERSION", 40),
    ] {
        assert_eq!(number_of(&entries, name).unwrap(), expected, "{name}");
    }
}

#[test]
fn x86_64_and_aarch64_tables_agree_with_sys_h() {
    let entries = parse_sys_h(&harvey_sys_h()).unwrap();
    let x86_64 = r9_consts("x86_64");
    let aarch64 = r9_consts("aarch64");
    assert_eq!(x86_64, aarch64, "the r9 dispatchers must share a table");

    for (name, number) in &x86_64 {
        let sys_name = normalized(name);
        assert_eq!(
            number_of(&entries, sys_name).unwrap(),
            *number,
            "{name} ({sys_name}) disagrees with Harvey sys.h"
        );
    }
}

#[test]
fn generator_implements_exactly_r9s_dispatched_set() {
    let x86_64 = r9_consts("x86_64");
    let mut expected: Vec<String> = x86_64.keys().map(|n| normalized(n).to_string()).collect();
    let mut actual: Vec<String> = STUBS.iter().map(|s| s.sys_name.to_string()).collect();
    expected.sort();
    actual.sort();
    assert_eq!(actual, expected);
    assert_eq!(STUBS.len(), 38);
}

#[test]
fn every_generated_stub_carries_its_sys_h_number_and_wire_arity() {
    let entries = parse_sys_h(&harvey_sys_h()).unwrap();
    let outputs = generate(&harvey_sys_h()).unwrap();
    assert_eq!(outputs.x86_64.matches("    syscall\n").count(), STUBS.len());
    assert_eq!(outputs.aarch64.matches("    svc #0\n").count(), STUBS.len());
    for stub in STUBS {
        let number = number_of(&entries, stub.sys_name).unwrap();
        let heading = format!(
            "/* {} ({}) -> {}; {} wire argument(s). */",
            stub.sys_name, number, stub.symbol, stub.arity
        );
        assert!(outputs.x86_64.contains(&heading), "x86_64 misses {heading}");
        assert!(outputs.aarch64.contains(&heading), "aarch64 misses {heading}");
        let x86_unwind = format!("    addq ${}, %rsp", 8 * (u64::from(stub.arity) + 1));
        assert!(outputs.x86_64.contains(&x86_unwind));
    }
}

#[test]
fn every_stub_symbol_is_unique() {
    let mut names: Vec<&str> = STUBS.iter().map(|s: &Stub| s.symbol).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len(), "duplicate stub symbol");
}

#[test]
fn committed_outputs_pass_check() {
    let root = default_root().expect("vendored apex root");
    let outputs = generate(&harvey_sys_h()).unwrap();
    check_outputs(&root, &outputs).unwrap_or_else(|drift| {
        panic!(
            "checked-in syscall artifacts are stale; run `cargo run -- --sys-h {}`:\n{}",
            root.join("sys/harvey_sys.h").display(),
            drift.join("\n")
        )
    });
}

#[test]
fn header_parity_for_every_sys_h_entry() {
    let entries = parse_sys_h(&harvey_sys_h()).unwrap();
    let outputs = generate(&harvey_sys_h()).unwrap();
    for entry in entries {
        let line = format!("#define R9_SYS_{} {}", entry.name, entry.number);
        assert!(outputs.header.contains(&line), "header misses {line}");
    }
}

#[test]
fn check_fails_on_a_simulated_drift() {
    let outputs = generate(&harvey_sys_h()).unwrap();
    let temp = std::env::temp_dir().join(format!(
        "r9-apex-parity-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    // A complete copy is not needed: check_outputs reads only the three paths.
    for (relative, contents) in outputs.files() {
        let path = temp.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    check_outputs(&temp, &outputs).unwrap();
    let drifted = temp.join("sys/r9_sys.h");
    std::fs::write(&drifted, "/* drift */\n").unwrap();
    let error = check_outputs(&temp, &outputs).unwrap_err();
    assert!(error[0].contains(&drifted.display().to_string()));
    std::fs::remove_dir_all(&temp).unwrap();
}
