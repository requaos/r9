mod common;

use common::{TempDir, aout64, elf64};
use devtools::obj::ar::{Archive, Member};
use devtools::obj::{Format, Object};

fn run(tool: &str, args: &[&str]) -> (i32, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let code = devtools::run_with(tool, &args, &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

#[test]
fn the_elf_fixture_has_both_symbols_and_sizes() {
    let bytes = elf64();
    let object = Object::parse(&bytes).unwrap();
    assert_eq!(object.format(), Format::Elf64);
    let symbols = object.symbols();
    let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"main"));
    assert!(names.contains(&"counter"));
    let main = symbols.iter().find(|s| s.name == "main").unwrap();
    assert_eq!(main.kind, 'T');
    assert_eq!(main.value, 0x401000);
    let local = symbols.iter().find(|s| s.name == "local").unwrap();
    assert_eq!(local.kind, 't');
    let sizes = object.sizes();
    assert_eq!((sizes.text, sizes.data, sizes.bss), (0x100, 0x20, 0x40));
}

#[test]
fn nm_reads_elf_and_sorts_by_address() {
    let dir = TempDir::new("obj-nm");
    let path = dir.write("a.out", &elf64());
    let (code, out, err) = run("nm", &["-n", path.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("T main"), "{out}");
    assert!(out.contains("t local"), "{out}");
    assert!(out.contains("D counter"), "{out}");
    assert!(out.contains("U undef"), "{out}");
    let main_at = out.find("T main").unwrap();
    let helper_at = out.find("T helper").unwrap();
    assert!(main_at < helper_at);
}

#[test]
fn size_prints_text_data_bss_and_total() {
    let dir = TempDir::new("obj-size");
    let path = dir.write("a.out", &elf64());
    let (code, out, err) = run("size", &[path.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("256t + 32d + 64b = 352"), "{out}");
}

#[test]
fn strip_removes_elf_symbols_and_keeps_the_loadable_bytes() {
    let dir = TempDir::new("obj-strip");
    let input = dir.write("in.elf", &elf64());
    let output = dir.join("stripped.elf");
    let (code, _, err) = run("strip", &["-o", output.to_str().unwrap(), input.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    let bytes = std::fs::read(&output).unwrap();
    let object = Object::parse(&bytes).unwrap();
    assert!(object.symbols().is_empty());
    let sizes = object.sizes();
    assert_eq!((sizes.text, sizes.data, sizes.bss), (0x100, 0x20, 0x40));
    // The text is still where the program header says it is.
    let elf = match &object {
        Object::Elf(elf) => elf,
        _ => panic!("stripped to the wrong format"),
    };
    assert_eq!(elf.entry, 0x401000);
    let text = elf.section_named(".text").unwrap();
    assert_eq!(text.offset, 0xb0);
}

#[test]
fn the_aout_fixture_is_read_stripped_and_sized() {
    let bytes = aout64();
    let object = Object::parse(&bytes).unwrap();
    assert_eq!(object.format(), Format::Aout);
    let symbols = object.symbols();
    assert!(symbols.iter().any(|s| s.name == "main" && s.kind == 'T'));
    assert!(symbols.iter().any(|s| s.name == "counter" && s.kind == 'D'));
    assert!(symbols.iter().any(|s| s.name == "undef" && s.kind == 'U'));
    let sizes = object.sizes();
    assert_eq!((sizes.text, sizes.data, sizes.bss), (16, 8, 8));
    let stripped = object.stripped().unwrap();
    let stripped = Object::parse(&stripped).unwrap();
    assert!(stripped.symbols().is_empty());
}

#[test]
fn nm_and_size_take_aout_too() {
    let dir = TempDir::new("obj-aout");
    let path = dir.write("6.out", &aout64());
    let (code, out, _) = run("nm", &["-g", path.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert!(out.contains("T main"));
    assert!(!out.contains("t local"), "{out}");
    let (code, out, _) = run("size", &[path.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert!(out.contains("16t + 8d + 8b = 32"), "{out}");
}

#[test]
fn a_real_r9_elf_can_be_inspected_and_stripped_when_one_is_built() {
    let candidates = [
        "../../../../../target/std/x86_64/devtools.elf",
        "../../../../../target/std/aarch64/devtools.elf",
    ];
    let Some(path) = candidates.iter().find(|path| std::path::Path::new(path).is_file()) else {
        return;
    };
    let bytes = std::fs::read(path).unwrap();
    let object = Object::parse(&bytes).unwrap();
    let symbols = object.symbols();
    assert!(symbols.iter().any(|symbol| symbol.name == "main"), "{}", path);
    let sizes = object.sizes();
    assert!(sizes.total() > 0);
    let stripped = object.stripped().unwrap();
    let stripped = Object::parse(&stripped).unwrap();
    assert!(stripped.symbols().is_empty());
    assert_eq!(stripped.sizes(), sizes);
    assert_eq!(stripped.entry(), object.entry());
}

#[test]
fn ar_packs_lists_extracts_and_writes_symdef() {
    let mut archive = Archive::default();
    archive.members.push(Member::object("a.o", elf64()));
    archive.members.push(Member::object("b.o", vec![1, 2, 3]));
    let bytes = archive.write(true);
    let back = Archive::parse(&bytes).unwrap();
    let members: Vec<&Member> =
        back.members.iter().filter(|member| member.name != devtools::obj::ar::SYMDEF).collect();
    assert_eq!(members.len(), 2);
    assert_eq!(members[1].data, vec![1, 2, 3]);
    let entries = devtools::obj::ar::symdef(&bytes);
    assert!(entries.iter().any(|(_, _, name)| name == "main"), "{entries:?}");
    let object = Object::parse(&members[0].data).unwrap();
    assert!(object.symbols().iter().any(|s| s.name == "main"));
}

#[test]
fn ar_cli_replaces_and_tables() {
    let dir = TempDir::new("obj-ar");
    let first = dir.write("a.o", &elf64());
    let archive = dir.join("lib.a");
    let (code, _, err) = run("ar", &["rv", archive.to_str().unwrap(), first.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    let (code, out, _) = run("ar", &["t", archive.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert!(out.contains("a.o"), "{out}");
    let bytes = std::fs::read(&archive).unwrap();
    assert!(devtools::obj::ar::symdef(&bytes).iter().any(|(_, _, name)| name == "main"));
}
