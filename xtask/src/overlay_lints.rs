//! The unsafe policy of the r9 std overlay (Phase 9's D-08), held where
//! the compiler's own lints cannot reach it.
//!
//! The overlay (`sys/src/libstd_r9/overlay/files/std/src/…`) is compiled
//! inside `std` by `-Zbuild-std`.  Its rustc lints are enforced since plan
//! 09-07's repair: `std_build` lifts cargo's lint cap for the crate `std`,
//! so a file's `#![forbid(unsafe_code)]` fails the build when it is broken
//! (until then cargo's `--cap-lints allow` silenced everything —
//! `09-07-LINTCAP.log`).  The kernel's other lock is clippy's
//! `undocumented_unsafe_blocks`, every `unsafe` under a `SAFETY:`
//! comment; that is not a rustc lint, and no clippy run reads a crate
//! cargo rebuilds.  This module holds the overlay to the same two rules by
//! reading its files, in `cargo xtask test`:
//!
//!   * a file that holds an unsafe OPERATION is one of the named floors
//!     (`FLOORS`): a block, an `unsafe impl`, an `unsafe trait` or an
//!     extern block is the floor's alone;
//!   * every other file says `#![forbid(unsafe_code)]`, by which rustc fails
//!     the build on any `unsafe` in it — except under a directory that must
//!     DECLARE an `unsafe fn` (an upstream trait's method, a public
//!     signature).  `#![forbid(unsafe_code)]` rejects the declaration itself
//!     ("declaration of an unsafe method"), and what a module's file says
//!     reaches every submodule of it, so such files are kept under a named
//!     signature directory (`SIGNATURES`; Phase 9's D-22, plan 09-19).
//!     Every file under one says `#![deny(unsafe_op_in_unsafe_fn)]`, by
//!     which rustc fails the build on an operation in a signature's body,
//!     and this lint fails on any other `unsafe` construct there.  A
//!     signature is no floor — no operation is under the directory — and a
//!     directory joins the list as a reviewed act, as a floor is added;
//!   * every `unsafe` block, function, impl, trait or extern block has a
//!     `// SAFETY:` comment above it — or, a function, an impl or a trait,
//!     a `# Safety` section in its documentation: clippy's rule.
//!
//! The root is the overlay's whole `std/src` (since plan 09-19, when
//! `std/src/os/` joined `std/src/sys/`): every `.rs` file under it is read.

use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

/// The overlay's floor modules, relative to its `std/src`: the files that
/// may hold an unsafe operation (UNSAFE-AUDIT's userland table).  A new one
/// is the owner's approval, as in `port/`.
pub const FLOORS: &[&str] = &[
    "sys/alloc/r9.rs",
    "sys/pal/r9/mod.rs",
    "sys/pal/r9/raw.rs",
    "sys/pal/r9/rt.rs",
    "sys/thread_local/key/r9.rs",
];

/// The overlay's signature directories, relative to its `std/src`: the
/// directories under which a file may declare an `unsafe fn` and hold no
/// operation (the module's header).  A directory joins this list as a
/// reviewed act, as a floor is added: `os/fd` with `std::os::fd`, and
/// `os/r9` with the fork of `std::os::r9` (plan 09-19, its third step).
pub const SIGNATURES: &[&str] = &["os/fd", "os/r9"];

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

    /// Whether the construct is an operation: everything but a function's
    /// signature, which the compiler checks the body of when the file
    /// forbids the operation.
    fn is_operation(self) -> bool {
        !matches!(self, Kind::Function)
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

/// Whether a file says `#![deny(unsafe_op_in_unsafe_fn)]`: rustc then fails
/// its build on an operation in an `unsafe fn`'s body.
pub fn denies_op_in_unsafe_fn(source: &str) -> bool {
    source.lines().any(|line| line.trim() == "#![deny(unsafe_op_in_unsafe_fn)]")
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

/// The overlay's files under `dir` (`/`-joined paths below it) with their
/// sources.
pub fn sources(dir: &Path) -> Vec<(String, String)> {
    files(dir)
        .into_iter()
        .map(|path| {
            let name = path.strip_prefix(dir).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            let source = fs::read_to_string(&path).expect("an overlay file reads as UTF-8");
            (name, source)
        })
        .collect()
}

/// Whether the file at `name` is under one of the signature directories.
fn is_signature_file(name: &str) -> bool {
    SIGNATURES.iter().any(|dir| name.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/')))
}

/// What one overlay file breaks of its policy, a line per finding: the
/// module header's rules.  `name` is the file's path below the overlay's
/// `std/src`.
pub fn file_findings(name: &str, source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let sites = sites(source);
    let floor = FLOORS.contains(&name);
    let signature = is_signature_file(name);
    let operation = sites.iter().find(|site| site.kind.is_operation());
    if floor && operation.is_none() {
        found.push(format!("{name}: a floor that holds no unsafe operation, and should forbid it"));
    }
    if signature {
        // Under a signature directory a file declares and does not operate:
        // rustc fails an operation in a signature's body, and any other
        // construct is this lint's.
        if let Some(site) = operation {
            found.push(format!(
                "{name}:{}: {} under a signature directory, which declares and does not operate",
                site.line,
                site.kind.name()
            ));
        }
        if !denies_op_in_unsafe_fn(source) {
            found.push(format!("{name}: no `#![deny(unsafe_op_in_unsafe_fn)]`"));
        }
    }
    if !floor && !signature {
        if let Some(site) = sites.first() {
            found.push(format!(
                "{name}:{}: {} in a file that is neither a floor nor under a signature directory",
                site.line,
                site.kind.name()
            ));
        }
        if !forbids_unsafe_code(source) {
            found.push(format!("{name}: no `#![forbid(unsafe_code)]`"));
        }
    }
    for site in undocumented(source) {
        found.push(format!(
            "{name}:{}: {} without a `SAFETY:` comment",
            site.line,
            site.kind.name()
        ));
    }
    found
}

/// What the overlay breaks of its policy, a line per finding, every file
/// under `dir` — the overlay's `std/src`; empty is the policy kept.  A
/// signature directory that declares no signature is named: its entry
/// would then only loosen the rule.
pub fn findings(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let files = sources(dir);
    for (name, source) in &files {
        found.extend(file_findings(name, source));
    }
    for dir in SIGNATURES {
        let under = |name: &str| name.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'));
        let declares = files.iter().any(|(name, source)| {
            under(name) && sites(source).iter().any(|site| !site.kind.is_operation())
        });
        if !declares {
            found.push(format!("{dir}: a signature directory that declares no unsafe fn"));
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
        // A function's signature is the one construct that is no operation.
        assert!(!Kind::Function.is_operation());
        for kind in [Kind::Block, Kind::Impl, Kind::Trait, Kind::ExternBlock] {
            assert!(kind.is_operation());
        }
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
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sys/src/libstd_r9/overlay/files/std/src");
        assert_eq!(findings(&root), Vec::<String>::new());
        let raw = fs::read_to_string(root.join("sys/pal/r9/raw.rs")).unwrap();
        assert!(!undocumented(&raw.replace("SAFETY:", "safety")).is_empty());
    }

    /// The overlay's whole `std/src` is read, `os/` with `sys/`: the files
    /// the policy names are among those under the root.
    #[test]
    fn the_root_is_the_whole_overlay() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sys/src/libstd_r9/overlay/files/std/src");
        let names: Vec<String> = sources(&root).into_iter().map(|(name, _)| name).collect();
        for floor in FLOORS {
            assert!(names.contains(&floor.to_string()), "{floor} is not under the root");
        }
        for signature in SIGNATURES {
            let under = format!("{signature}/");
            assert!(
                names.iter().any(|name| name.starts_with(&under)),
                "no file is read under {signature}"
            );
        }
        assert!(
            names.iter().any(|name| name.starts_with("os/")),
            "the overlay's os/ files are read: {names:?}"
        );
        assert!(
            names.iter().any(|name| name.starts_with("sys/fs/")),
            "the overlay's sys/ files are read: {names:?}"
        );
    }

    /// Under a signature directory (D-22) a file declares an `unsafe fn`
    /// and operates not: `#![forbid(unsafe_code)]` would reject the
    /// declaration itself, so every file there says
    /// `#![deny(unsafe_op_in_unsafe_fn)]`, an operation in it is this lint's
    /// finding, and a signature directory is told by its path.  Anywhere
    /// else that is no floor an `unsafe` construct is a finding, a
    /// signature as much as an operation; a floor that holds only
    /// signatures is no floor.
    #[test]
    fn a_signature_directory_declares_and_does_not_operate() {
        let signature = "/// # Safety\n/// The caller owns the descriptor.\npub unsafe fn from_raw(fd: i32) -> Self {\n    Self { fd }\n}\n";
        let deny = "#![deny(unsafe_op_in_unsafe_fn)]\n";
        assert!(file_findings("os/fd/owned.rs", &format!("{deny}{signature}")).is_empty());
        // The module's own file declares nothing and says the same.
        assert!(file_findings("os/fd/mod.rs", deny).is_empty());
        // A file under one may say the `forbid` too, as `os/r9/fs.rs` does:
        // it declares nothing, and holds the directory's attribute for its
        // parent's sake.
        assert!(
            file_findings(
                "os/r9/fs.rs",
                "#![forbid(unsafe_code)]\n#![deny(unsafe_op_in_unsafe_fn)]\n"
            )
            .is_empty()
        );

        assert_eq!(
            file_findings("os/fd/owned.rs", signature),
            ["os/fd/owned.rs: no `#![deny(unsafe_op_in_unsafe_fn)]`"]
        );
        let block = "#![deny(unsafe_op_in_unsafe_fn)]\n// SAFETY: said.\nunsafe {}\n";
        assert_eq!(
            file_findings("os/fd/owned.rs", block),
            [
                "os/fd/owned.rs:3: an unsafe block under a signature directory, which declares and does not operate"
            ]
        );
        let both =
            format!("#![deny(unsafe_op_in_unsafe_fn)]\n{signature}// SAFETY: said.\nunsafe {{}}\n");
        assert_eq!(
            file_findings("os/fd/raw.rs", &both),
            [
                "os/fd/raw.rs:8: an unsafe block under a signature directory, which declares and does not operate"
            ]
        );
        let undocumented = "#![deny(unsafe_op_in_unsafe_fn)]\npub unsafe fn from_raw(fd: i32) -> Self { Self { fd } }\n";
        assert_eq!(
            file_findings("os/fd/raw.rs", &undocumented),
            ["os/fd/raw.rs:2: an unsafe fn without a `SAFETY:` comment"]
        );
        assert_eq!(
            file_findings("sys/fs/r9.rs", signature),
            [
                "sys/fs/r9.rs:3: an unsafe fn in a file that is neither a floor nor under a signature directory",
                "sys/fs/r9.rs: no `#![forbid(unsafe_code)]`",
            ]
        );
        let plain = "#![forbid(unsafe_code)]\n// SAFETY: said.\nunsafe {}\n";
        assert_eq!(
            file_findings("sys/fs/r9.rs", plain),
            [
                "sys/fs/r9.rs:3: an unsafe block in a file that is neither a floor nor under a signature directory"
            ]
        );
        let floor_of_signatures = "/// # Safety\n/// x\npub unsafe fn f() {}\n";
        assert_eq!(
            file_findings("sys/pal/r9/rt.rs", floor_of_signatures),
            ["sys/pal/r9/rt.rs: a floor that holds no unsafe operation, and should forbid it"]
        );
        let floor_with_a_block = "// SAFETY: x\nunsafe {}\n";
        assert!(file_findings("sys/pal/r9/rt.rs", floor_with_a_block).is_empty());
        // The directory is told by its path: a sibling spelled alike is no signature directory.
        assert!(!is_signature_file("os/fdx/raw.rs"));
        assert!(!is_signature_file("sys/os/fd/raw.rs"));
    }

    /// A signature directory that declares no signature is named across
    /// its files, which no one file can show.
    #[test]
    fn a_signature_directory_is_named_when_no_file_under_it_declares() {
        let dir = std::env::temp_dir().join(format!("overlay-lints-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sys/pal/r9")).unwrap();
        fs::write(dir.join("sys/pal/r9/rt.rs"), "// SAFETY: x\nunsafe {}\n").unwrap();
        // A signature under every signature directory: nothing to find.
        for signature in SIGNATURES {
            fs::create_dir_all(dir.join(signature)).unwrap();
            fs::write(dir.join(signature).join("mod.rs"), "#![deny(unsafe_op_in_unsafe_fn)]\n")
                .unwrap();
            fs::write(
                dir.join(signature).join("raw.rs"),
                "#![deny(unsafe_op_in_unsafe_fn)]\n/// # Safety\n/// x\npub unsafe fn f() {}\n",
            )
            .unwrap();
        }
        assert_eq!(findings(&dir), Vec::<String>::new());
        // Every one emptied: each is named, in the list's order.
        for signature in SIGNATURES {
            fs::write(dir.join(signature).join("raw.rs"), "#![deny(unsafe_op_in_unsafe_fn)]\n")
                .unwrap();
        }
        let named: Vec<String> = SIGNATURES
            .iter()
            .map(|directory| {
                format!("{directory}: a signature directory that declares no unsafe fn")
            })
            .collect();
        assert_eq!(findings(&dir), named);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_floor_is_named_by_its_path() {
        for floor in FLOORS {
            assert!(floor.ends_with(".rs") && !floor.starts_with('/'), "{floor}");
            assert!(floor.starts_with("sys/"), "{floor}: the root is the overlay's std/src");
        }
        for signature in SIGNATURES {
            assert!(!signature.starts_with('/') && !signature.ends_with('/'), "{signature}");
            assert!(
                signature.starts_with("os/"),
                "{signature}: the floors are all under sys/, and a signature directory is no floor"
            );
        }
        assert_eq!(SIGNATURES, &["os/fd", "os/r9"][..]);
    }
}
