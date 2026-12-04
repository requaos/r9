//! The unsafe policy of the r9 std overlay (Phase 9's D-08), held where
//! the compiler's own lints cannot reach it.
//!
//! The overlay (`sys/src/libstd_r9/overlay/files/std/src/sys/…`) is
//! compiled inside `std` by `-Zbuild-std`.  Its rustc lints are enforced
//! since plan 09-07's repair: `std_build` lifts cargo's lint cap for the
//! crate `std`, so a file's `#![forbid(unsafe_code)]` fails the build when
//! it is broken (until then cargo's `--cap-lints allow` silenced
//! everything — `09-07-LINTCAP.log`).  The kernel's other lock is clippy's
//! `undocumented_unsafe_blocks`, every `unsafe` under a `SAFETY:`
//! comment; that is not a rustc lint, and no clippy run reads a crate
//! cargo rebuilds.  This module holds the overlay to the same two rules by
//! reading its files, in `cargo xtask test`:
//!
//!   * a file that holds `unsafe` is one of the named floors (`FLOORS`);
//!     every other file says `#![forbid(unsafe_code)]`;
//!   * every `unsafe` block, function, impl, trait or extern block has a
//!     `// SAFETY:` comment above it — or, a function, an impl or a trait,
//!     a `# Safety` section in its documentation: clippy's rule.

use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

/// The overlay's floor modules, relative to its `std/src/sys`: the files
/// that may hold `unsafe` (UNSAFE-AUDIT's userland table).  A new one is
/// the owner's approval, as in `port/`.
pub const FLOORS: &[&str] =
    &["alloc/r9.rs", "pal/r9/mod.rs", "pal/r9/raw.rs", "pal/r9/rt.rs", "thread_local/key/r9.rs"];

/// The kind of `unsafe` a construct is, as a finding names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Block,
    Function,
    Impl,
    Trait,
    ExternBlock,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Block => "an unsafe block",
            Kind::Function => "an unsafe fn",
            Kind::Impl => "an unsafe impl",
            Kind::Trait => "an unsafe trait",
            Kind::ExternBlock => "an unsafe extern block",
        }
    }
}

/// One `unsafe` construct in a source: its kind and its line, from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Site {
    pub kind: Kind,
    pub line: usize,
}

/// A source line for line with its comments and string literals blanked:
/// what is left is code, and a line that is only a comment is only spaces.
fn code_only(source: &str) -> Vec<String> {
    // What the scan is inside: 0 code, 1 a string, 2 a line comment.  A
    // block comment is counted in `depth`.
    let (mut state, mut depth) = (0u8, 0usize);
    let mut code = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        let mut keep = false;
        match (state, depth) {
            (0, 0) => match c {
                '/' if chars.peek() == Some(&'/') => {
                    chars.next();
                    state = 2;
                }
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    depth = 1;
                }
                '"' => state = 1,
                _ => keep = true,
            },
            (1, _) => match c {
                '\\' => {
                    chars.next();
                }
                '"' => state = 0,
                _ => {}
            },
            _ => {}
        }
        if depth > 0 {
            if c == '/' && chars.peek() == Some(&'*') {
                chars.next();
                depth += 1;
            } else if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                depth -= 1;
            }
            keep = false;
        }
        if c == '\n' {
            state = 0;
        }
        code.push(if keep {
            c
        } else if c == '\n' {
            '\n'
        } else {
            ' '
        });
    }
    code.split('\n').map(str::to_owned).collect()
}

/// Where `word` stands whole in `text`: not glued to the identifier
/// characters around it.
fn find_word(text: &str, word: &str) -> Option<usize> {
    text.match_indices(word).map(|(at, _)| at).find(|&at| {
        let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        !ident(text[..at].chars().next_back()) && !ident(text[at + word.len()..].chars().next())
    })
}

/// The `unsafe` constructs in a source.
pub fn sites(source: &str) -> Vec<Site> {
    let mut found = Vec::new();
    for (i, line) in code_only(source).iter().enumerate() {
        let mut rest = line.as_str();
        while let Some(at) = find_word(rest, "unsafe") {
            rest = &rest[at + "unsafe".len()..];
            let after = rest.trim_start();
            let is = |w: &str| {
                after.starts_with(w)
                    && !after[w.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
            };
            // `unsafe [extern "C"] fn name(…)` is a function; `unsafe extern "C" {`,
            // an extern block; `#[unsafe(…)]`, an attribute.  A `fn` with a
            // parenthesis where a name would be is a function pointer's type
            // (`unsafe extern "C" fn(*mut u8)`): nothing to document.
            let name_follows = find_word(after, "fn")
                .is_some_and(|at| !after[at + 2..].trim_start().starts_with('('));
            let kind = if after.starts_with('(') {
                None
            } else if after.starts_with('{') {
                Some(Kind::Block)
            } else if (is("fn") || is("extern")) && name_follows {
                Some(Kind::Function)
            } else if is("impl") {
                Some(Kind::Impl)
            } else if is("trait") || is("auto") {
                Some(Kind::Trait)
            } else if is("extern") && find_word(after, "fn").is_none() {
                Some(Kind::ExternBlock)
            } else {
                None
            };
            if let Some(kind) = kind {
                found.push(Site { kind, line: i + 1 });
            }
        }
    }
    found
}

/// The `unsafe` constructs of a source that have no `// SAFETY:` comment
/// in the run of comments above them — nor, a function, an impl or a
/// trait, a `# Safety` heading in that run's documentation.
pub fn undocumented(source: &str) -> Vec<Site> {
    let code = code_only(source);
    sites(source).into_iter().filter(|site| !documented(source, &code, *site)).collect()
}

/// Whether the comments directly above the construct at `site` document
/// it: read upward past attributes and blank lines, to the line of code
/// that ends them.
fn documented(source: &str, code: &[String], site: Site) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    let mut brackets = 0usize;
    for (raw, blanked) in lines[..site.line - 1].iter().zip(&code[..site.line - 1]).rev() {
        let text = raw.trim();
        let left = blanked.trim();
        if brackets > 0 || left.starts_with("#[") {
            brackets = (brackets + blanked.matches('[').count())
                .saturating_sub(blanked.matches(']').count());
        } else if left.is_empty() {
            if text.is_empty() {
                continue;
            }
            // A line that is only a comment.
            let section = text.trim_start_matches('/').trim_start().starts_with("# Safety");
            if text.contains("SAFETY:")
                || (section && matches!(site.kind, Kind::Function | Kind::Impl | Kind::Trait))
            {
                return true;
            }
        } else {
            return false;
        }
    }
    false
}

/// Whether a file says `#![forbid(unsafe_code)]`.
pub fn forbids_unsafe_code(source: &str) -> bool {
    source.lines().any(|line| line.trim() == "#![forbid(unsafe_code)]")
}

/// The overlay's files under `dir`, by their path below it (`/`-joined).
pub fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut queue = vec![dir.to_path_buf()];
    while let Some(dir) = queue.pop() {
        for entry in fs::read_dir(dir).expect("the overlay's directory") {
            let path = entry.expect("an entry of the overlay's directory").path();
            if path.is_dir() {
                queue.push(path);
            } else if path.extension() == Some(OsStr::new("rs")) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// What the overlay breaks of its policy, a line per finding: a file that
/// holds `unsafe` without being a floor, a floor that holds none, a file
/// that is no floor and does not forbid `unsafe`, and every undocumented
/// construct.  `dir` is the overlay's `std/src/sys`; empty is the policy
/// kept.
pub fn findings(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for path in files(dir) {
        let name = path.strip_prefix(dir).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        let source = fs::read_to_string(&path).expect("an overlay file reads as UTF-8");
        let sites = sites(&source);
        let floor = FLOORS.contains(&name.as_str());
        if floor && sites.is_empty() {
            found.push(format!("{name}: a floor that holds no unsafe, and should forbid it"));
        } else if !floor && !sites.is_empty() {
            found.push(format!(
                "{name}:{}: {} in a file that is no floor",
                sites[0].line,
                sites[0].kind.name()
            ));
        }
        if !floor && !forbids_unsafe_code(&source) {
            found.push(format!("{name}: no `#![forbid(unsafe_code)]`"));
        }
        for site in undocumented(&source) {
            found.push(format!(
                "{name}:{}: {} without a `SAFETY:` comment",
                site.line,
                site.kind.name()
            ));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn undocumented_at(source: &str) -> Vec<(usize, Kind)> {
        undocumented(source).iter().map(|s| (s.line, s.kind)).collect()
    }

    /// Every form of `unsafe` is a site, modifiers and all; an attribute
    /// spelled `#[unsafe(…)]`, and the word in a comment or a string, is not.
    #[test]
    fn every_unsafe_construct_is_a_site_and_nothing_else_is() {
        let source = "// unsafe { in a comment\n\
                      let s = \"unsafe fn x() {}\";\n\
                      #[unsafe(naked)]\n\
                      unsafe extern \"C\" fn sys(a: usize) -> isize { 0 }\n\
                      pub unsafe fn brk() -> isize { 0 }\n\
                      unsafe impl Send for X {}\n\
                      unsafe trait T {}\n\
                      unsafe extern \"C\" {\n    static END: u8;\n}\n\
                      /* unsafe impl */ let _ = if unsafe { 1 } == 1 { 2 };\n\
                      let _ = match x {\n    _ => unsafe { g() },\n};\n";
        assert_eq!(
            sites(source).iter().map(|s| (s.line, s.kind)).collect::<Vec<_>>(),
            [
                (4, Kind::Function),
                (5, Kind::Function),
                (6, Kind::Impl),
                (7, Kind::Trait),
                (8, Kind::ExternBlock),
                (11, Kind::Block),
                (13, Kind::Block)
            ]
        );
        // A function pointer's type is no function.
        let pointers =
            "pub type Dtor = unsafe extern \"C\" fn(*mut u8);\nlet f: unsafe fn() = g;\n";
        assert!(sites(pointers).is_empty());
    }

    /// A `SAFETY:` comment directly above documents; blank lines, other
    /// comments and attributes in between do not part them; a line of code
    /// does.
    #[test]
    fn a_safety_comment_above_documents_and_code_parts() {
        assert!(undocumented_at("// SAFETY: said.\nunsafe {}\n").is_empty());
        assert!(
            undocumented_at("// SAFETY: said.\nlet _ = if unsafe { 1 } == 1 { 2 };\n").is_empty()
        );
        let attributes =
            "// SAFETY: because.\n#[inline]\n#[allow(clippy::let_unit_value)]\nunsafe {}\n";
        assert!(
            undocumented_at(attributes).is_empty(),
            "the comment run above reaches past attributes"
        );
        let parted = "// SAFETY: for the first.\nunsafe {}\n\nunsafe {}\n";
        assert_eq!(undocumented_at(parted), [(4, Kind::Block)]);
        assert_eq!(undocumented_at("// An ordinary comment.\nunsafe {}\n"), [(2, Kind::Block)]);
        assert_eq!(undocumented_at("unsafe {}\n"), [(1, Kind::Block)]);
        assert_eq!(
            undocumented_at("// SAFETY: for what is above.\n*p = 1;\nunsafe {}\n"),
            [(3, Kind::Block)]
        );
    }

    /// A function, an impl or a trait may carry a `# Safety` section
    /// instead; a block may not.
    #[test]
    fn a_safety_section_documents_a_function_an_impl_or_a_trait() {
        let function = "/// What it does.\n///\n/// # Safety\n///\n/// The caller says so.\npub unsafe fn f() {}\n";
        assert!(undocumented_at(function).is_empty());
        assert_eq!(undocumented_at("/// What it does.\nunsafe fn f() {}\n"), [(2, Kind::Function)]);
        assert_eq!(undocumented_at("/// # Safety\nunsafe {}\n"), [(2, Kind::Block)]);
    }

    /// An attribute holding a string with brackets in it is one attribute.
    #[test]
    fn an_attribute_is_skipped_whole() {
        let source =
            "#[doc = \"[not a bracket that counts]\"]\n// SAFETY: above.\nunsafe impl X for Y {}\n";
        assert!(undocumented_at(source).is_empty());
    }

    /// The overlay keeps its policy, and the rule bites: a floor with its
    /// `SAFETY:` words removed is not clean.
    #[test]
    fn the_overlay_keeps_its_policy() {
        let sys = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sys/src/libstd_r9/overlay/files/std/src/sys");
        assert_eq!(findings(&sys), Vec::<String>::new());
        let raw = fs::read_to_string(sys.join("pal/r9/raw.rs")).unwrap();
        assert!(!undocumented(&raw.replace("SAFETY:", "safety")).is_empty());
    }

    #[test]
    fn a_floor_is_named_by_its_path() {
        for floor in FLOORS {
            assert!(floor.ends_with(".rs") && !floor.starts_with('/'), "{floor}");
        }
    }
}
