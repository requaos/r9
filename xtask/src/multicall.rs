//! Every name an image stages for a multi-call ELF must reach a tool that
//! binary dispatches (H20.4). The scan is static, like `lintcontract`: it
//! reads the manifests and each multi-call crate's `src/` without
//! compiling anything.
//!
//! - M1: a staged name resolves through the crate's `canonical` rules (its
//!   `TOOLS`/`PROBES` list, its alias table, the `h<tool>` prefix where the
//!   crate accepts it, or the crate's own name).
//! - M2: the resolved tool is not in `STUBS`: a name the binary answers to
//!   but that refuses, or runs a stand-in for, the Harvey program.
//! - M3: every alias target is a tool, and every tool outside `STUBS` has a
//!   dispatch arm (`"tool" =>` or `"tool" |` somewhere under `src/`).
//! - M4: an ELF staged under a name other than its own is registered here,
//!   as a multi-call binary or as one that ignores `argv[0]`.
//!
//! One failure lists every problem, prefixed `multicall:`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::image;

const EXAMPLES: &str = "sys/src/libstd_r9/examples";

/// A multi-call crate whose `main` picks the tool from `argv[0]`.
struct MultiCall {
    krate: &'static str,
    /// Whether `canonical` accepts `h<tool>` for every tool.
    h_prefix: bool,
}

const MULTICALL: &[MultiCall] = &[
    MultiCall { krate: "archivetools", h_prefix: true },
    MultiCall { krate: "auxtools", h_prefix: true },
    MultiCall { krate: "coreutils", h_prefix: true },
    MultiCall { krate: "cpusrv", h_prefix: true },
    MultiCall { krate: "devtools", h_prefix: true },
    MultiCall { krate: "fstools", h_prefix: true },
    MultiCall { krate: "games", h_prefix: false },
    MultiCall { krate: "gateprobes", h_prefix: false },
    MultiCall { krate: "guitools", h_prefix: true },
    MultiCall { krate: "nettools", h_prefix: true },
    MultiCall { krate: "upas-tools", h_prefix: false },
];

/// ELFs that run the same program whatever name they are staged under.
const SINGLE: &[&str] = &[
    "bar",
    "cat",
    "echo",
    "exportfs",
    "factotum",
    "fossilsrv",
    "ls",
    "markerinit",
    "migd",
    "migctl",
    "netmgr",
    "paint",
    "r9-git",
    "r9-starship",
    "ramfs",
    "rc",
    // sam's own argv[0] check makes `aux/samterm` the terminal half.
    "sam",
    "smokeinit",
    "substrateinit",
    "ventisrv",
    "vwhois",
    "wc",
    "webfs",
];

/// Tools that dispatch but are not the Harvey program, so no image may stage
/// them: (crate, tool, why).
const STUBS: &[(&str, &str, &str)] = &[
    ("auxtools", "antiword", "listed in TOOLS but not dispatched"),
    ("coreutils", "syscall", "refuses every call"),
    ("fstools", "9nfs", "refused by name: not ported"),
    ("fstools", "aquarela", "refused by name: not ported"),
    ("fstools", "cfs", "refused by name: not ported"),
    ("fstools", "cifs", "refused by name: not ported"),
    ("fstools", "cwfs", "refused by name: not ported"),
    ("fstools", "fscfs", "refused by name: not ported"),
    ("fstools", "nfs", "refused by name: not ported"),
    ("fstools", "ramcfs", "refused by name: not ported"),
    ("fstools", "ratfs", "refused by name: not ported"),
    ("fstools", "srvold9p", "refused by name: not ported"),
    ("nettools", "6in4", "prints fixed sample addresses and exits 0"),
    ("nettools", "aan", "sends one private hello and exits 0; no relay"),
    ("nettools", "ppp", "prints frames and exits 0"),
    ("nettools", "pppoe", "prints frames and exits 0"),
    ("nettools", "pptp", "prints frames and exits 0"),
    ("nettools", "pptpd", "prints frames and exits 0"),
    ("nettools", "rarpd", "reads a packet file, never the ether"),
    ("nettools", "rlogind", "unstaged under mesh-only (owner decision 2026-12-16)"),
    ("nettools", "telnetd", "unstaged under mesh-only (owner decision 2026-12-16)"),
    ("nettools", "snoopy", "reads a pcap file, never the ether"),
    ("nettools", "traceroute", "prints a probe plan and exits 0"),
];

/// The names one multi-call crate answers to.
struct Names {
    tools: BTreeSet<String>,
    aliases: Vec<(String, String)>,
}

/// Check every committed manifest against the multi-call crates in `workspace`.
pub fn check(workspace: &Path) -> Result<()> {
    let mut problems = Vec::new();
    let mut crates = Vec::new();
    for multi in MULTICALL {
        match crate_names(workspace, multi, &mut problems) {
            Some(names) => crates.push((multi, names)),
            None => continue,
        }
    }
    let mut paths = Vec::new();
    collect_manifests(&workspace.join("xtask/manifests"), &mut paths);
    paths.sort();
    for path in &paths {
        let rel = path.strip_prefix(workspace).unwrap_or(path).display().to_string();
        let manifest = match fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| image::parse_manifest(&text).map_err(|e| e.to_string()))
        {
            Ok(manifest) => manifest,
            Err(e) => {
                problems.push(format!("{rel}: {e}"));
                continue;
            }
        };
        for file in &manifest.file {
            let Some(stem) = file.from.as_deref().and_then(|from| from.strip_suffix(".elf")) else {
                continue;
            };
            let elf = stem.rsplit('/').next().unwrap_or(stem);
            let name = file.path.rsplit('/').next().unwrap_or(&file.path);
            check_name(&rel, &file.path, elf, name, &crates, &mut problems);
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(format!(
        "multicall: {} problem(s) — a staged name must run a ported tool (H20.4):\n{}",
        problems.len(),
        problems.join("\n")
    )
    .into())
}

fn check_name(
    manifest: &str,
    path: &str,
    elf: &str,
    name: &str,
    crates: &[(&MultiCall, Names)],
    problems: &mut Vec<String>,
) {
    let Some((multi, names)) = crates.iter().find(|(multi, _)| multi.krate == elf) else {
        if name != elf && !SINGLE.contains(&elf) {
            problems.push(format!(
                "{manifest}: {path}: {elf}.elf is staged under another name but is not registered \
                 in xtask/src/multicall.rs"
            ));
        }
        return;
    };
    if name == multi.krate {
        return;
    }
    let Some(tool) = canonical(multi, names, name) else {
        problems.push(format!("{manifest}: {path}: {elf}.elf has no tool named {name}"));
        return;
    };
    if let Some((_, _, why)) = STUBS.iter().find(|(krate, stub, _)| *krate == elf && *stub == tool)
    {
        problems.push(format!("{manifest}: {path}: {elf} {tool} is a stub ({why})"));
    }
}

fn canonical<'a>(multi: &MultiCall, names: &'a Names, name: &str) -> Option<&'a str> {
    if let Some(tool) = names.tools.get(name) {
        return Some(tool);
    }
    if let Some((_, tool)) = names.aliases.iter().find(|(alias, _)| alias == name) {
        return names.tools.get(tool.as_str()).map(String::as_str);
    }
    if multi.h_prefix {
        return name.strip_prefix('h').and_then(|tool| names.tools.get(tool)).map(String::as_str);
    }
    None
}

fn crate_names(workspace: &Path, multi: &MultiCall, problems: &mut Vec<String>) -> Option<Names> {
    let dir = workspace.join(EXAMPLES).join(multi.krate);
    let lib = dir.join("src/lib.rs");
    let Ok(src) = fs::read_to_string(&lib) else {
        problems.push(format!("{}: unreadable", lib.display()));
        return None;
    };
    let tools: BTreeSet<String> = const_literals(&src, "TOOLS")
        .or_else(|| const_literals(&src, "PROBES"))?
        .into_iter()
        .collect();
    let pairs = const_literals(&src, "IMAGE_ALIASES").or_else(|| const_literals(&src, "ALIASES"));
    let aliases: Vec<(String, String)> = pairs
        .unwrap_or_default()
        .chunks(2)
        .filter_map(|pair| match pair {
            [alias, tool] => Some((alias.clone(), tool.clone())),
            _ => None,
        })
        .collect();
    let krate = multi.krate;
    if src.contains("strip_prefix('h')") != multi.h_prefix {
        problems
            .push(format!("{krate}: h_prefix in xtask/src/multicall.rs disagrees with src/lib.rs"));
    }
    for (alias, tool) in &aliases {
        if !tools.contains(tool) {
            problems.push(format!("{krate}: alias {alias} names {tool}, which is not a tool"));
        }
    }
    let mut sources = String::new();
    let mut files = Vec::new();
    collect_rs(&dir.join("src"), &mut files);
    for file in files {
        sources.push_str(&fs::read_to_string(file).unwrap_or_default());
    }
    for tool in &tools {
        if STUBS.iter().any(|(stub_crate, stub, _)| *stub_crate == krate && stub == tool) {
            continue;
        }
        // auxtools runs `usb/<tool>` as `<tool>`.
        let arm = tool.rsplit('/').next().unwrap_or(tool);
        let quoted = format!("\"{arm}\"");
        let dispatched = sources.match_indices(&quoted).any(|(at, _)| {
            let rest = sources[at + quoted.len()..].trim_start();
            rest.starts_with("=>") || rest.starts_with('|')
        });
        if !dispatched {
            problems.push(format!("{krate}: tool {tool} has no dispatch arm"));
        }
    }
    for (stub_crate, stub, _) in STUBS {
        if stub_crate == &krate && !tools.contains(*stub) {
            problems.push(format!("{krate}: STUBS lists {stub}, which is not a tool"));
        }
    }
    Some(Names { tools, aliases })
}

/// The string literals of `const NAME: … = &[ … ];` in `src`, line comments
/// skipped.
fn const_literals(src: &str, name: &str) -> Option<Vec<String>> {
    let start = src.find(&format!("const {name}:"))?;
    let body = &src[start..];
    let open = body.find("= &[")? + 4;
    let close = body[open..].find("];")? + open;
    let mut out = Vec::new();
    for line in body[open..close].lines() {
        let line = line.split("//").next().unwrap_or("");
        let mut parts = line.split('"');
        parts.next();
        while let (Some(literal), _) = (parts.next(), parts.next()) {
            out.push(literal.to_string());
        }
    }
    Some(out)
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn collect_manifests(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_manifests(&path, out);
        } else if path.extension().is_some_and(|e| e == "toml") {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
    }

    #[test]
    fn the_committed_manifests_stage_only_dispatched_tools() {
        check(&workspace()).unwrap_or_else(|e| panic!("{e}"));
    }

    #[test]
    fn const_literals_reads_lists_and_pairs_and_skips_comments() {
        let src = "pub const TOOLS: &[&str] = &[\n    // ip/\n    \"a\", \"b\",\n    \"c\",\n];\n\
                   pub const IMAGE_ALIASES: &[(&str, &str)] = &[(\"ha\", \"a\")];\n";
        assert_eq!(const_literals(src, "TOOLS").unwrap(), ["a", "b", "c"]);
        assert_eq!(const_literals(src, "IMAGE_ALIASES").unwrap(), ["ha", "a"]);
        assert!(const_literals(src, "PROBES").is_none());
    }

    fn names(tools: &[&str], aliases: &[(&str, &str)]) -> Names {
        Names {
            tools: tools.iter().map(|t| t.to_string()).collect(),
            aliases: aliases.iter().map(|(a, t)| (a.to_string(), t.to_string())).collect(),
        }
    }

    #[test]
    fn r9_git_and_git_alias_are_registered_and_staged_in_general_manifests() {
        assert!(SINGLE.contains(&"r9-git"), "r9-git must accept the git alias");
        let mut problems = Vec::new();
        check_name("m", "/amd64/bin/git", "r9-git", "git", &[], &mut problems);
        check_name("m", "/amd64/bin/r9-git", "r9-git", "r9-git", &[], &mut problems);
        assert!(problems.is_empty(), "{problems:?}");
        let root = workspace();
        for (arch, manifest, elf) in [
            ("arm64", "xtask/manifests/arm64/desktop.toml", "target/std/aarch64/r9-git.elf"),
            ("amd64", "xtask/manifests/amd64/cpu.toml", "target/std/x86_64/r9-git.elf"),
        ] {
            let text = fs::read_to_string(root.join(manifest)).unwrap();
            let parsed = image::parse_manifest(&text).unwrap();
            for name in ["r9-git", "git"] {
                let path = format!("/{arch}/bin/{name}");
                assert!(
                    parsed.file.iter().any(|file| {
                        file.path == path && file.from.as_deref() == Some(elf)
                    }),
                    "{manifest} must stage {path} from {elf}"
                );
            }
        }
    }

    #[test]
    fn unknown_names_dangling_aliases_and_stubs_are_refused() {
        let aux = MultiCall { krate: "auxtools", h_prefix: true };
        let net = MultiCall { krate: "nettools", h_prefix: true };
        let crates = vec![
            (&aux, names(&["cron"], &[("tcp9902", "authsrv")])),
            (&net, names(&["ping", "traceroute"], &[])),
        ];
        let mut problems = Vec::new();
        for name in ["cron", "hcron", "auxtools"] {
            check_name("m", name, "auxtools", name, &crates, &mut problems);
        }
        check_name("m", "hping", "nettools", "hping", &crates, &mut problems);
        assert!(problems.is_empty(), "{problems:?}");
        for name in ["hkeyfs", "tcp9902"] {
            check_name("m", name, "auxtools", name, &crates, &mut problems);
        }
        check_name("m", "htraceroute", "nettools", "htraceroute", &crates, &mut problems);
        check_name("m", "x", "mystery", "x", &crates, &mut problems);
        check_name("m", "hcat", "cat", "hcat", &crates, &mut problems);
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(problems[0].contains("no tool named hkeyfs"));
        assert!(problems[1].contains("no tool named tcp9902"));
        assert!(problems[2].contains("traceroute is a stub"));
        assert!(problems[3].contains("not registered"));
    }
}
