//! RETIRE-01 — every kernel device registered in r9's devtab is safe Rust.
//!
//! The devtab is `port/src/namec.rs`'s `registry_attach` match.  For every
//! arm this auditor resolves the device module, proves it is declared in
//! `port/src/lib.rs` (or carries the attribute itself), and scans the module
//! for `unsafe` outside the four documented floor modules.  The three device
//! cores whose `#` arms are not wired yet (`#A`, `#V`, `#P`) are included so
//! the checklist covers them the day `namec` grows the arm.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::report::{Finding, RequirementReport};
use crate::text;

const ID: &str = "RETIRE-01";
const TITLE: &str = "Every device in the devtab is safe Rust";

/// The documented unsafe floor modules.  A device module is never one of
/// these, but the exclusion is stated here so the rule is one constant.
const FLOOR_MODULES: [&str; 4] = ["globalalloc", "mcslock", "devip_waker", "framestore"];

/// Device cores that exist in `port/src/` before their `namec` arms land.
/// Once an arm lands, the registry wins and this hint is ignored.
const UNREGISTERED_CORES: [(char, &str); 3] =
    [('A', "devaudio"), ('V', "devvm"), ('P', "devvirtioport")];

#[derive(Clone, Debug)]
struct RegistryArm {
    rune: char,
    module: String,
    line: usize,
}

#[derive(Clone, Debug)]
struct LibDecl {
    forbid: bool,
}

#[derive(Clone, Debug)]
struct Device {
    rune: char,
    module: String,
    registered: bool,
    line: Option<usize>,
}

pub fn audit(root: &Path) -> RequirementReport {
    let mut report = RequirementReport::new(ID, TITLE);
    let namec_path = root.join("port/src/namec.rs");
    let lib_path = root.join("port/src/lib.rs");

    let namec = match fs::read_to_string(&namec_path) {
        Ok(source) => source,
        Err(error) => {
            return report
                .summary("port/src/namec.rs is unreadable")
                .count("devices", 0)
                .count("clean", 0)
                .count("open", 0)
                .finding(
                    Finding::error(format!("cannot read port/src/namec.rs: {error}"))
                        .at("port/src/namec.rs", None),
                );
        }
    };
    let lib = match fs::read_to_string(&lib_path) {
        Ok(source) => source,
        Err(error) => {
            return report
                .summary("port/src/lib.rs is unreadable")
                .count("devices", 0)
                .count("clean", 0)
                .count("open", 0)
                .finding(
                    Finding::error(format!("cannot read port/src/lib.rs: {error}"))
                        .at("port/src/lib.rs", None),
                );
        }
    };

    let arms = parse_registry(&namec);
    let declarations = parse_lib_declarations(&lib);
    let mut devices: Vec<Device> = arms
        .iter()
        .map(|arm| Device {
            rune: arm.rune,
            module: arm.module.clone(),
            registered: true,
            line: Some(arm.line),
        })
        .collect();

    let registered_modules: BTreeSet<String> = devices.iter().map(|d| d.module.clone()).collect();
    for (rune, module) in UNREGISTERED_CORES {
        if registered_modules.contains(module) {
            continue;
        }
        if module_file(root, module).is_some() {
            devices.push(Device {
                rune,
                module: module.to_string(),
                registered: false,
                line: None,
            });
        }
    }

    let mut clean = 0u64;
    let mut present = 0u64;
    let mut forbidden = 0u64;
    let mut unsafe_free = 0u64;
    let mut registered_count = 0u64;
    let mut unregistered_count = 0u64;
    let mut total_unsafe = 0u64;

    for device in &devices {
        if device.registered {
            registered_count += 1;
        } else {
            unregistered_count += 1;
        }

        let Some(file) = module_file(root, &device.module) else {
            report = report.finding(
                Finding::error(format!(
                    "#{} names crate::{} but port/src/{}.rs does not exist",
                    device.rune, device.module, device.module
                ))
                .at("port/src/namec.rs", device.line),
            );
            continue;
        };
        present += 1;

        let declaration = declarations.get(&device.module);
        let inner_forbid = file_has_inner_forbid(&file);
        let lib_forbid = declaration.is_some_and(|decl| decl.forbid);
        let forbid_ok = lib_forbid || inner_forbid;
        if forbid_ok {
            forbidden += 1;
        } else {
            report = report.finding(
                Finding::error(format!(
                    "#{} module {} carries neither #[forbid(unsafe_code)] in lib.rs nor \
                     #![forbid(unsafe_code)] in its source",
                    device.rune, device.module
                ))
                .at(text::relative(root, &file), None),
            );
        }

        if declaration.is_none() {
            report = report.finding(
                Finding::error(format!(
                    "#{} module {} is not declared in port/src/lib.rs",
                    device.rune, device.module
                ))
                .at("port/src/lib.rs", None),
            );
        }

        let skip_unsafe = FLOOR_MODULES.contains(&device.module.as_str());
        let sites =
            if skip_unsafe { Vec::new() } else { scan_module_unsafe(root, &device.module, &file) };
        let unsafe_ok = sites.is_empty();
        if unsafe_ok {
            unsafe_free += 1;
        } else {
            total_unsafe += sites.len() as u64;
            for (path, line, snippet) in &sites {
                report = report.finding(
                    Finding::error(format!(
                        "#{} module {} contains unsafe outside the floor modules: {}",
                        device.rune, device.module, snippet
                    ))
                    .at(path.clone(), Some(*line)),
                );
            }
        }

        let mut tags = Vec::new();
        if lib_forbid {
            tags.push("lib-forbid");
        }
        if inner_forbid {
            tags.push("inner-forbid");
        }
        if declaration.is_none() {
            tags.push("not-declared");
        }
        if !device.registered {
            tags.push("core-not-wired");
        }
        report = report.detail(format!(
            "#{} {:<14} {} [{}{}]",
            device.rune,
            device.module,
            text::relative(root, &file),
            if tags.is_empty() { "clean".to_string() } else { tags.join(", ") },
            if device.registered { "" } else { ", registered=no" }
        ));

        if forbid_ok && unsafe_ok && declaration.is_some() {
            clean += 1;
        }
    }

    let devices_total = devices.len() as u64;
    let open = devices_total.saturating_sub(clean);
    report = report
        .summary(format!(
            "{devices_total} devices: {clean} clean, {open} open \
             ({registered_count} registered, {unregistered_count} cores awaiting a namec arm)"
        ))
        .count("devices", devices_total)
        .count("registered", registered_count)
        .count("unregistered_cores", unregistered_count)
        .count("modules_present", present)
        .count("forbid_declared", forbidden)
        .count("unsafe_free", unsafe_free)
        .count("unsafe_sites", total_unsafe)
        .count("clean", clean)
        .count("open", open);

    if clean != devices_total && open == 0 {
        report = report.finding(Finding::error("device audit accounting mismatch"));
    }

    report
}

fn module_file(root: &Path, module: &str) -> Option<PathBuf> {
    let base = root.join("port/src");
    let file = base.join(format!("{module}.rs"));
    if file.is_file() {
        return Some(file);
    }
    let nested = base.join(module).join("mod.rs");
    if nested.is_file() {
        return Some(nested);
    }
    None
}

fn file_has_inner_forbid(file: &Path) -> bool {
    let Ok(source) = fs::read_to_string(file) else {
        return false;
    };
    source.lines().take(200).any(|line| line.trim_start().starts_with("#![forbid(unsafe_code)]"))
}

fn module_sources(root: &Path, module: &str, main: &Path) -> Vec<PathBuf> {
    let mut sources = vec![main.to_path_buf()];
    let dir = root.join("port/src").join(module);
    if dir.is_dir()
        && let Ok(entries) = fs::read_dir(&dir)
    {
        let mut nested: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .collect();
        nested.sort();
        for path in nested {
            // devip/waker.rs is mounted as the crate-root devip_waker floor
            // module, not as a submodule of devip.
            if module == "devip" && path.file_name().is_some_and(|name| name == "waker.rs") {
                continue;
            }
            sources.push(path);
        }
    }
    sources
}

fn scan_module_unsafe(root: &Path, module: &str, main: &Path) -> Vec<(String, usize, String)> {
    let mut sites = Vec::new();
    for source_path in module_sources(root, module, main) {
        let Ok(source) = fs::read_to_string(&source_path) else {
            continue;
        };
        let masked = text::mask_comments_and_literals(&source);
        for (index, line) in masked.lines().enumerate() {
            let has_unsafe = line
                .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .any(|word| word == "unsafe");
            if has_unsafe {
                let original = source.lines().nth(index).unwrap_or(line).trim().to_string();
                sites.push((
                    text::relative(root, &source_path),
                    index + 1,
                    original.chars().take(120).collect(),
                ));
            }
        }
    }
    sites
}

fn parse_registry(source: &str) -> Vec<RegistryArm> {
    let masked = text::mask_comments_and_literals(source);
    let Some((start, end)) = text::braced_body(&masked, "fn registry_attach") else {
        return Vec::new();
    };
    let body = &source[start..end];
    let base_line = text::line_of(source, start);
    let mut arms = Vec::new();
    for (index, line) in body.lines().enumerate() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('\'') {
            continue;
        }
        let Some((rune, rest)) = parse_char_literal(trimmed) else {
            continue;
        };
        let Some(arrow) = rest.find("=>") else {
            continue;
        };
        let expression = &rest[arrow + 2..];
        if let Some(module) = device_module(expression) {
            arms.push(RegistryArm { rune, module, line: base_line + index });
        }
    }
    arms
}

fn parse_char_literal(input: &str) -> Option<(char, &str)> {
    let mut chars = input.char_indices();
    let (_, quote) = chars.next()?;
    if quote != '\'' {
        return None;
    }
    let (_, first) = chars.next()?;
    let value = if first == '\\' {
        let (_, escaped) = chars.next()?;
        match escaped {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '0' => '\0',
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            other => other,
        }
    } else {
        first
    };
    let (close_index, close) = chars.next()?;
    if close != '\'' {
        return None;
    }
    Some((value, &input[close_index + 1..]))
}

fn device_module(expression: &str) -> Option<String> {
    let start = expression.find("crate::")? + "crate::".len();
    let rest = &expression[start..];
    let end = rest.find(|ch: char| !(ch.is_alphanumeric() || ch == '_')).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let module = &rest[..end];
    let after = &rest[end..];
    if after.starts_with("::attach") { Some(module.to_string()) } else { None }
}

fn parse_lib_declarations(source: &str) -> std::collections::BTreeMap<String, LibDecl> {
    let mut declarations = std::collections::BTreeMap::new();
    let masked = text::mask_comments_and_literals(source);
    let lines: Vec<&str> = masked.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        let Some(module) = declared_module(line) else {
            continue;
        };
        let mut forbid = line.contains("#[forbid(unsafe_code)]");
        let mut probe = index;
        while probe > 0 {
            probe -= 1;
            let previous = lines[probe].trim();
            if previous.is_empty() {
                continue;
            }
            if previous.contains("#[forbid(unsafe_code)]") {
                forbid = true;
            }
            if !previous.starts_with('#') {
                break;
            }
        }
        declarations.insert(module.to_string(), LibDecl { forbid });
    }
    declarations
}

fn declared_module(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let rest = if let Some(index) = trimmed.find("pub mod ") {
        &trimmed[index + "pub mod ".len()..]
    } else if let Some(index) = trimmed.find("mod ") {
        &trimmed[index + "mod ".len()..]
    } else {
        return None;
    };
    let end = rest.find(|ch: char| !(ch.is_alphanumeric() || ch == '_')).unwrap_or(rest.len());
    if end == 0 { None } else { Some(&rest[..end]) }
}
