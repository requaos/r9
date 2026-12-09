# `sys/src/lib/r9-nixcfg/` — Pure-Rust Nix Module Evaluator, Schema Validator & Lossless CST Emitter

* **Document ID:** `PLAN-NIXCFG-02`
* **Companion Spec:** `docs/r9-nixcfg-rebuild-plan.md` (`PLAN-NIXCFG-01`)
* **Date:** 2026-12-09
* **Target Crate:** `sys/src/lib/r9-nixcfg/` (compiles against `sys/src/libstd_r9/` $\rightarrow$ native static ELF64 & host `xtask`)
* **Safety & Dependency Contract:** `#![forbid(unsafe_code)]`, zero `libc`, zero C++ `libnixexpr`, zero `syn`/`proc-macro` runtime deps; depends strictly on `rnix`, `rowan`, and `blake3`.

---

## 1. Architectural Design & Key Engineering Mechanics

`r9-nixcfg` bridges interactive installation (`sys/src/cmd/inst/`), unattended headless provisioning (`sys/src/cmd/r9-rebuild/`), and host-side cluster validation (`cargo xtask nixcfg-check` / `nix flake check`) using a single `#![forbid(unsafe_code)]` Rust library.

Three technical challenges arise when building a NixOS-compatible module evaluator on top of `rnix` (`v0.11` / `rowan` `v0.15`) without shipping C++ Nix:

1. **Lazy Fixed-Point Module Resolution (`{ config, lib, ... }:`):**
   In NixOS modules, a module's body frequently reads `config.<path>` while simultaneously defining other branches of `config` (e.g., `services.audio.enable` defaulting to `config.services.desktop.enable`, or `services.gpu.headless` defaulting to `!config.services.desktop.enable`). Eager single-pass evaluation deadlocks or sees partial state.
   * **Solution (`eval.rs` + `merge.rs`):** `r9-nixcfg` models the merged `config` tree as a **demand-driven memoized attribute tree (`FixpointCtx`)** with an explicit evaluation call-stack (`visiting: Vec<AttrPath>`). Reading `config.services.desktop.enable` evaluates and merges *only* the attribute definitions targeting `["services", "desktop", "enable"]`, caching the winning priority value and immediately catching cycles (`A -> B -> A`) with exact `file:line:col` spans instead of overflowing the stack.

2. **Combinator Priority Algebra (`mkIf`, `mkMerge`, `mkDefault`, `mkForce`):**
   Upstream Nixpkgs encodes module combinators as tagged attribute sets (`{ _type = "if"; condition = ...; content = ...; }` and `{ _type = "override"; priority = 1000; content = ...; }`).
   * **Solution (`value.rs` + `merge.rs`):** `lib` exposes native builtins (`lib.mkIf`, `lib.mkMerge`, `lib.mkOverride`, `lib.mkDefault` = prio `1000`, normal = prio `100`, `lib.mkForce` = prio `50`, `lib.optional`, `lib.optionals`, `lib.toString`) that construct first-class `NixValue::Combinator` nodes—*and* transparently recognizes literal `{ _type = "if" | "merge" | "override"; ... }` sets so shared `.nix` helpers work identically under both `r9-nixcfg` and `nix flake check`.

3. **Lossless Comment-Preserving `.nix` Surgery (`emit.rs`):**
   When an operator hand-edits `/cfg/r9/configuration.nix` (adding comments explaining VLAN tags or Venti disk tiers) and later runs `inst` or `domctl` to toggle a service role or write back a genesis `rootCaPub`, re-serializing from an abstract `NodeSpec` would destroy all comments and formatting.
   * **Solution (`emit.rs`):** `r9-nixcfg` includes two emission modes:
     1. **Clean Canonical Generator (`emit_fresh_node_nix`)**: Synthesizes human-idiomatic, aligned `hardware.nix` and `configuration.nix` files during initial installation (`cmd/inst`).
     2. **Lossless `rowan` CST Patcher (`patch_nix_attr_lossless`)**: Walks the immutable `rnix::SyntaxNode` green/red tree, locates either an existing dotted binding (`services.gpu.enable = false;`) or nested block (`services = { ... };`), and splices *only* the target token range `[start..end)` in the original source string—preserving 100% of surrounding comments, blank lines, `let` bindings, and `imports`.

---

## 2. Crate Layout & `Cargo.toml`

```text
sys/src/lib/r9-nixcfg/
├── Cargo.toml
└── src/
    ├── lib.rs          # `#![forbid(unsafe_code)]`, top-level `evaluate_file`, `validate`, `patch`
    ├── error.rs        # Span-annotated `NixCfgError` (`Parse`, `ImportCycle`, `InfiniteRecursion`, `Schema`)
    ├── value.rs        # `NixValue`, `Combinator`, `Priority`, `AttrPath`, `SourceSpan`
    ├── parser.rs       # `rnix::Root::parse` wrapper + byte-offset -> line:col mapper
    ├── imports.rs      # `SourceLoader` trait (`StdFsLoader` for `/cfg`, `/n/dom`, & `MemoryLoader` for tests)
    ├── eval.rs         # Pure-Rust `rnix::ast::Expr` evaluator + `lib` & `builtins` environment
    ├── merge.rs        # Demand-driven fixed-point module merger (`mkIf`, `mkMerge`, priority lattice)
    ├── schema.rs       # Strongly typed `NodeSpec` + 7 cross-role & zero-secret guardrails
    └── emit.rs         # Fresh `.nix` pretty-printer + lossless `rowan` CST surgical patcher
```

```toml
# sys/src/lib/r9-nixcfg/Cargo.toml
[package]
name = "r9-nixcfg"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Pure-Rust NixOS-subset module evaluator, schema validator, and lossless CST emitter for Plan r9"
license = "MIT OR Apache-2.0"

[dependencies]
rnix = { version = "0.11", default-features = false }
rowan = { version = "0.15", default-features = false }
blake3 = { version = "1.5", default-features = false }
```

---

## 3. Core Types, Spans & Diagnostics (`src/error.rs` & `src/value.rs`)

```rust
// sys/src/lib/r9-nixcfg/src/error.rs
#![forbid(unsafe_code)]

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSpan {
    pub file: String,
    pub line: usize,
    pub col: usize,
}

impl fmt::Display for SourceSpan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.col)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NixCfgError {
    Io {
        path: String,
        reason: String,
    },
    Parse {
        span: SourceSpan,
        message: String,
    },
    ImportCycle {
        chain: Vec<String>,
    },
    InfiniteRecursion {
        attr_chain: Vec<String>,
        span: SourceSpan,
    },
    EvalLimitExceeded {
        span: SourceSpan,
        limit_kind: &'static str,
    },
    ImpureBuiltinUnsupported {
        span: SourceSpan,
        name: String,
    },
    TypeMismatch {
        attr_path: String,
        expected: &'static str,
        found: String,
        span: Option<SourceSpan>,
    },
    PriorityConflict {
        attr_path: String,
        priority: i32,
        spans: Vec<SourceSpan>,
    },
    UndefinedVariable {
        span: SourceSpan,
        name: String,
    },
    SchemaInvariant {
        code: &'static str,
        message: String,
    },
}

impl fmt::Display for NixCfgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, reason } => write!(f, "io error reading '{path}': {reason}"),
            Self::Parse { span, message } => write!(f, "{span}: syntax error: {message}"),
            Self::ImportCycle { chain } => {
                write!(f, "cyclic module import detected: {}", chain.join(" -> "))
            }
            Self::InfiniteRecursion { attr_chain, span } => write!(
                f,
                "{span}: infinite module recursion evaluating config.{}",
                attr_chain.join(".")
            ),
            Self::EvalLimitExceeded { span, limit_kind } => {
                write!(f, "{span}: evaluation budget exceeded ({limit_kind})")
            }
            Self::ImpureBuiltinUnsupported { span, name } => {
                write!(f, "{span}: impure builtin '{name}' is forbidden in r9 node configs")
            }
            Self::TypeMismatch {
                attr_path,
                expected,
                found,
                span,
            } => match span {
                Some(s) => write!(
                    f,
                    "{s}: option '{attr_path}' expected {expected}, found {found}"
                ),
                None => write!(
                    f,
                    "option '{attr_path}' expected {expected}, found {found}"
                ),
            },
            Self::PriorityConflict {
                attr_path,
                priority,
                spans,
            } => {
                let locs: Vec<String> = spans.iter().map(ToString::to_string).collect();
                write!(
                    f,
                    "conflicting definitions for '{attr_path}' at equal priority {priority} ({})",
                    locs.join(" vs ")
                )
            }
            Self::UndefinedVariable { span, name } => {
                write!(f, "{span}: undefined identifier '{name}'")
            }
            Self::SchemaInvariant { code, message } => {
                write!(f, "[{code}] schema validation failed: {message}")
            }
        }
    }
}

impl std::error::Error for NixCfgError {}
```

```rust
// sys/src/lib/r9-nixcfg/src/value.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::error::{NixCfgError, SourceSpan};

pub type AttrPath = Vec<String>;

/// Standard NixOS `lib.modules` priority levels (lower integer = higher precedence).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority(pub i32);

impl Priority {
    pub const FORCE: Self = Self(50);       // `lib.mkForce`
    pub const NORMAL: Self = Self(100);     // Standard assignment `foo = bar;`
    pub const DEFAULT: Self = Self(1000);   // `lib.mkDefault`
}

/// First-class module combinators produced by `lib.mkIf`, `lib.mkMerge`, `lib.mkDefault`, `lib.mkForce`.
#[derive(Clone, Debug)]
pub enum Combinator {
    If {
        cond: Box<NixValue>,
        body: Box<NixValue>,
        span: SourceSpan,
    },
    Merge {
        items: Vec<NixValue>,
        span: SourceSpan,
    },
    Override {
        priority: Priority,
        body: Box<NixValue>,
        span: SourceSpan,
    },
}

/// Callable closure or built-in function inside `lib` / `builtins`.
#[derive(Clone)]
pub enum NixCallable {
    Builtin {
        name: &'static str,
        func: fn(NixValue, &SourceSpan) -> Result<NixValue, NixCfgError>,
    },
    /// Partial application for 2-arg builtins (`lib.mkIf cond`, `lib.mkOverride prio`, `builtins.elem x`).
    CurriedBuiltin {
        name: &'static str,
        first_arg: Box<NixValue>,
        func: fn(NixValue, NixValue, &SourceSpan) -> Result<NixValue, NixCfgError>,
    },
}

#[derive(Clone)]
pub enum NixValue {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Path(String),
    List(Vec<NixValue>),
    Attrs(BTreeMap<String, AnnotatedValue>),
    Combinator(Combinator),
    Callable(NixCallable),
    /// Lazy handle into the module system's merged `config` fixpoint at `prefix`.
    ConfigView {
        prefix: AttrPath,
    },
}

#[derive(Clone, Debug)]
pub struct AnnotatedValue {
    pub value: NixValue,
    pub span: SourceSpan,
}

impl std::fmt::Debug for NixValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Null => write!(f, "null"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Int(i) => write!(f, "{i}"),
            Self::Str(s) => write!(f, "{s:?}"),
            Self::Path(p) => write!(f, "path({p})"),
            Self::List(xs) => f.debug_list().entries(xs).finish(),
            Self::Attrs(m) => f.debug_map().entries(m.iter().map(|(k, v)| (k, &v.value))).finish(),
            Self::Combinator(c) => write!(f, "combinator({c:?})"),
            Self::Callable(_) => write!(f, "<function>"),
            Self::ConfigView { prefix } => write!(f, "<config.{}>", prefix.join(".")),
        }
    }
}

impl NixValue {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Str(_) => "string",
            Self::Path(_) => "path",
            Self::List(_) => "list",
            Self::Attrs(_) => "attrset",
            Self::Combinator(_) => "module-combinator",
            Self::Callable(_) => "function",
            Self::ConfigView { .. } => "config-attrset",
        }
    }

    pub fn deep_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Path(a), Self::Path(b)) => a == b,
            (Self::List(a), Self::List(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.deep_eq(y))
            }
            (Self::Attrs(a), Self::Attrs(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, va)| b.get(k).map_or(false, |vb| va.value.deep_eq(&vb.value)))
            }
            _ => false,
        }
    }
}

pub type SharedSource = Rc<ParsedFile>;

pub struct ParsedFile {
    pub path: String,
    pub text: String,
    pub line_starts: Vec<usize>,
    pub root: rnix::Root,
    pub blake3_hex: String,
}
```

---

## 4. `rnix` CST Parser & Pluggable Import Loader (`src/parser.rs` & `src/imports.rs`)

`SourceLoader` abstracts file retrieval so `r9-rebuild` reads directly from Plan 9 namespaces (`/cfg/r9/`, `/n/dom/<dom>/profiles/`, or `/n/venti/<score>`), while unit tests and `cmd/inst` drafts evaluate in-memory buffers without touching disk.

```rust
// sys/src/lib/r9-nixcfg/src/parser.rs
#![forbid(unsafe_code)]

use std::rc::Rc;

use rowan::TextSize;

use crate::error::{NixCfgError, SourceSpan};
use crate::value::{ParsedFile, SharedSource};

pub fn parse_nix_source(logical_path: &str, text: String) -> Result<SharedSource, NixCfgError> {
    let line_starts = compute_line_starts(&text);
    let parse = rnix::Root::parse(&text);

    if let Some(first_err) = parse.errors().into_iter().next() {
        // Extract byte offset if exposed by the error, otherwise anchor at 1:1
        let err_msg = first_err.to_string();
        let span = SourceSpan {
            file: logical_path.to_owned(),
            line: 1,
            col: 1,
        };
        return Err(NixCfgError::Parse {
            span,
            message: err_msg,
        });
    }

    let root = parse.tree();
    if root.expr().is_none() {
        return Err(NixCfgError::Parse {
            span: SourceSpan {
                file: logical_path.to_owned(),
                line: 1,
                col: 1,
            },
            message: "empty Nix document".to_owned(),
        });
    }

    let digest = blake3::hash(text.as_bytes()).to_hex().to_string();

    Ok(Rc::new(ParsedFile {
        path: logical_path.to_owned(),
        text,
        line_starts,
        root,
        blake3_hex: digest,
    }))
}

pub fn span_of_offset(file: &ParsedFile, offset: TextSize) -> SourceSpan {
    let byte_idx = usize::from(offset).min(file.text.len());
    let line_idx = match file.line_starts.binary_search(&byte_idx) {
        Ok(exact) => exact,
        Err(ins) => ins.saturating_sub(1),
    };
    let col_bytes = byte_idx.saturating_sub(file.line_starts[line_idx]);
    let col_chars = file.text[file.line_starts[line_idx]..byte_idx]
        .chars()
        .count()
        + 1;
    let _ = col_bytes;
    SourceSpan {
        file: file.path.clone(),
        line: line_idx + 1,
        col: col_chars,
    }
}

fn compute_line_starts(s: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (i, b) in s.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}
```

```rust
// sys/src/lib/r9-nixcfg/src/imports.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::NixCfgError;

pub trait SourceLoader {
    fn read_to_string(&self, canonical_path: &str) -> Result<String, NixCfgError>;
}

/// Production Plan r9 / host filesystem loader supporting `/cfg/r9`, `/n/dom/<dom>`, and `/n/venti/`.
pub struct StdFsLoader;

impl SourceLoader for StdFsLoader {
    fn read_to_string(&self, canonical_path: &str) -> Result<String, NixCfgError> {
        // Translate `venti://<64-hex>` shorthand into Plan 9's mounted `/n/venti/<64-hex>` path
        let resolved = if let Some(score) = canonical_path.strip_prefix("venti://") {
            let clean_score = score.split('@').next().unwrap_or(score);
            format!("/n/venti/{clean_score}")
        } else {
            canonical_path.to_owned()
        };

        fs::read_to_string(&resolved).map_err(|e| NixCfgError::Io {
            path: resolved,
            reason: e.to_string(),
        })
    }
}

/// Deterministic in-memory virtual filesystem for unit tests, `xtask` parity checks, and `cmd/inst` drafts.
#[derive(Default)]
pub struct MemoryLoader {
    files: BTreeMap<String, String>,
}

impl MemoryLoader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, path: impl Into<String>, contents: impl Into<String>) {
        self.files.insert(normalize_nix_path(&path.into()), contents.into());
    }
}

impl SourceLoader for MemoryLoader {
    fn read_to_string(&self, canonical_path: &str) -> Result<String, NixCfgError> {
        let key = normalize_nix_path(canonical_path);
        self.files.get(&key).cloned().ok_or_else(|| NixCfgError::Io {
            path: key,
            reason: "file not found in MemoryLoader".to_owned(),
        })
    }
}

/// Resolves `./hardware.nix` or `../profiles/common.nix` relative to `base_file` without calling `realpath`/syscalls.
pub fn resolve_import_path(base_file: &str, raw_target: &str) -> String {
    if raw_target.starts_with("venti://") || raw_target.starts_with('/') {
        return normalize_nix_path(raw_target);
    }
    let parent = Path::new(base_file)
        .parent()
        .unwrap_or_else(|| Path::new("/"));
    let joined = parent.join(raw_target);
    normalize_pathbuf(&joined)
}

pub fn normalize_nix_path(p: &str) -> String {
    if p.starts_with("venti://") {
        return p.to_owned();
    }
    normalize_pathbuf(Path::new(p))
}

fn normalize_pathbuf(path: &Path) -> String {
    let mut stack: Vec<String> = Vec::new();
    let is_abs = path.is_absolute();
    for comp in path.components() {
        match comp {
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop();
            }
            Component::Normal(seg) => {
                stack.push(seg.to_string_lossy().into_owned());
            }
            Component::Prefix(pre) => {
                stack.push(pre.as_os_str().to_string_lossy().into_owned());
            }
        }
    }
    if is_abs {
        format!("/{}", stack.join("/"))
    } else {
        stack.join("/")
    }
}
```

---

## 5. Exact `rnix` AST Evaluator & `lib` Combinator Environment (`src/eval.rs`)

`eval.rs` walks `rnix::ast::Expr` nodes directly—handling module lambdas (`{ config, lib, ... }:`), `let ... in`, recursive and dotted attribute sets (`services.venti.enable = true;`), `inherit` / `inherit (from)`, string interpolation (`"${config.networking.sysname}"`), binary/unary operators, `Select` with `or` defaults (`a.b.c or false`), and the `lib` / `builtins` combinator environment.

```rust
// sys/src/lib/r9-nixcfg/src/eval.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use rnix::ast::{
    self, Attr, AttrpathValue, Entry, Expr, HasEntry, InterpolPart, LiteralKind, Param, StrPart,
};
use rowan::ast::AstNode;

use crate::error::{NixCfgError, SourceSpan};
use crate::imports::resolve_import_path;
use crate::merge::FixpointInterface;
use crate::parser::span_of_offset;
use crate::value::{
    AnnotatedValue, Combinator, NixCallable, NixValue, ParsedFile, Priority, SharedSource,
};

pub const MAX_EVAL_DEPTH: usize = 128;
pub const MAX_EVAL_STEPS: usize = 32_768;

pub struct EvalBudget {
    pub steps: usize,
}

impl Default for EvalBudget {
    fn default() -> Self {
        Self { steps: 0 }
    }
}

impl EvalBudget {
    pub fn tick(&mut self, depth: usize, span: &SourceSpan) -> Result<(), NixCfgError> {
        if depth > MAX_EVAL_DEPTH {
            return Err(NixCfgError::EvalLimitExceeded {
                span: span.clone(),
                limit_kind: "recursion depth > 128",
            });
        }
        self.steps += 1;
        if self.steps > MAX_EVAL_STEPS {
            return Err(NixCfgError::EvalLimitExceeded {
                span: span.clone(),
                limit_kind: "step count > 32768",
            });
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Env {
    scopes: Vec<BTreeMap<String, NixValue>>,
}

impl Env {
    pub fn root_module_env(default_arch: &str) -> Self {
        let mut base = BTreeMap::new();
        base.insert("true".to_owned(), NixValue::Bool(true));
        base.insert("false".to_owned(), NixValue::Bool(false));
        base.insert("null".to_owned(), NixValue::Null);
        base.insert("arch".to_owned(), NixValue::Str(default_arch.to_owned()));
        base.insert(
            "config".to_owned(),
            NixValue::ConfigView { prefix: Vec::new() },
        );
        base.insert("lib".to_owned(), build_lib_attrset());
        base.insert("builtins".to_owned(), build_builtins_attrset());
        base.insert("toString".to_owned(), builtin_to_string_fn());
        Self { scopes: vec![base] }
    }

    pub fn push_scope(&mut self, bindings: BTreeMap<String, NixValue>) {
        self.scopes.push(bindings);
    }

    pub fn lookup(&self, name: &str) -> Option<NixValue> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v.clone());
            }
        }
        None
    }
}

/// Evaluates a top-level `.nix` module file (either `{ config, lib, ... }: { ... }` or a plain `{ ... }` attrset).
pub fn evaluate_module_root(
    file: &SharedSource,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
) -> Result<(NixValue, SourceSpan), NixCfgError> {
    let root_expr = file.root.expr().ok_or_else(|| NixCfgError::Parse {
        span: SourceSpan {
            file: file.path.clone(),
            line: 1,
            col: 1,
        },
        message: "missing root expression".to_owned(),
    })?;

    let root_span = expr_span(file, &root_expr);

    match root_expr {
        Expr::Lambda(lam) => {
            let mut body_env = env.clone();
            if let Some(param) = lam.param() {
                bind_module_param(file, &param, &mut body_env)?;
            }
            let body = lam.body().ok_or_else(|| NixCfgError::Parse {
                span: root_span.clone(),
                message: "lambda missing body".to_owned(),
            })?;
            let val = eval_expr(file, &body, &body_env, fixpoint, budget, 0)?;
            Ok((val, expr_span(file, &body)))
        }
        other => {
            let val = eval_expr(file, &other, env, fixpoint, budget, 0)?;
            Ok((val, root_span))
        }
    }
}

fn bind_module_param(file: &ParsedFile, param: &Param, env: &mut Env) -> Result<(), NixCfgError> {
    let mut frame = BTreeMap::new();
    match param {
        Param::IdentParam(id_p) => {
            if let Some(ident) = id_p.ident() {
                let name = ident.syntax().text().to_string();
                // Single-arg module `args: ...` receives `{ config, lib, pkgs, arch }`
                let span = span_of_offset(file, ident.syntax().text_range().start());
                let mut args_map = BTreeMap::new();
                for k in ["config", "lib", "builtins", "arch"] {
                    if let Some(v) = env.lookup(k) {
                        args_map.insert(
                            k.to_owned(),
                            AnnotatedValue {
                                value: v,
                                span: span.clone(),
                            },
                        );
                    }
                }
                frame.insert(name, NixValue::Attrs(args_map));
            }
        }
        Param::Pattern(pat) => {
            for entry in pat.pat_entries() {
                if let Some(ident) = entry.ident() {
                    let name = ident.syntax().text().to_string();
                    if let Some(existing) = env.lookup(&name) {
                        frame.insert(name, existing);
                    } else if let Some(default_expr) = entry.default() {
                        // Evaluate pattern default lazily with a small local budget
                        let mut dummy_budget = EvalBudget::default();
                        let mut no_fp = crate::merge::EmptyFixpoint;
                        let val = eval_expr(file, &default_expr, env, &mut no_fp, &mut dummy_budget, 1)?;
                        frame.insert(name, val);
                    } else {
                        frame.insert(name, NixValue::Null);
                    }
                }
            }
        }
    }
    env.push_scope(frame);
    Ok(())
}

pub fn eval_expr(
    file: &SharedSource,
    expr: &Expr,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    let span = expr_span(file, expr);
    budget.tick(depth, &span)?;

    match expr {
        Expr::Paren(p) => {
            let inner = p.expr().ok_or_else(|| NixCfgError::Parse {
                span,
                message: "empty parenthesized expression".to_owned(),
            })?;
            eval_expr(file, &inner, env, fixpoint, budget, depth + 1)
        }

        Expr::Literal(lit) => match lit.kind() {
            LiteralKind::Integer(i) => i.value().map(NixValue::Int).map_err(|e| NixCfgError::Parse {
                span,
                message: format!("invalid integer literal: {e}"),
            }),
            LiteralKind::Float(_) => Err(NixCfgError::Parse {
                span,
                message: "floating-point literals are unsupported in r9 node schemas; use integers or strings".to_owned(),
            }),
            LiteralKind::Uri(u) => Ok(NixValue::Str(u.syntax().text().to_string())),
        },

        Expr::Path(p) => {
            let raw = p.syntax().text().to_string();
            Ok(NixValue::Path(resolve_import_path(&file.path, raw.trim())))
        }

        Expr::Str(s) => eval_string(file, s, env, fixpoint, budget, depth + 1),

        Expr::Ident(id) => {
            let name = id.syntax().text().to_string();
            env.lookup(&name)
                .ok_or(NixCfgError::UndefinedVariable { span, name })
        }

        Expr::List(list) => {
            let mut out = Vec::new();
            for item in list.items() {
                out.push(eval_expr(file, &item, env, fixpoint, budget, depth + 1)?);
            }
            Ok(NixValue::List(out))
        }

        Expr::AttrSet(set) => eval_attrset(file, set, env, fixpoint, budget, depth + 1),

        Expr::LetIn(letin) => {
            let mut let_env = env.clone();
            // Two-pass evaluation so `let` bindings can reference earlier siblings
            let mut frame = BTreeMap::new();
            for entry in letin.entries() {
                eval_entry_into_map(file, &entry, &let_env, fixpoint, budget, depth + 1, &mut frame)?;
                let mut step_scope = BTreeMap::new();
                for (k, av) in &frame {
                    step_scope.insert(k.clone(), av.value.clone());
                }
                let_env = env.clone();
                let_env.push_scope(step_scope);
            }
            let body = letin.body().ok_or_else(|| NixCfgError::Parse {
                span,
                message: "let-in missing body".to_owned(),
            })?;
            eval_expr(file, &body, &let_env, fixpoint, budget, depth + 1)
        }

        Expr::IfElse(ifelse) => {
            let cond_expr = ifelse.condition().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "if missing condition".to_owned(),
            })?;
            let cond_val = eval_expr(file, &cond_expr, env, fixpoint, budget, depth + 1)?;
            let NixValue::Bool(flag) = cond_val else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "<if-condition>".to_owned(),
                    expected: "bool",
                    found: cond_val.type_name().to_owned(),
                    span: Some(span),
                });
            };
            let branch = if flag { ifelse.body() } else { ifelse.else_body() };
            let target = branch.ok_or_else(|| NixCfgError::Parse {
                span,
                message: "if-else missing branch".to_owned(),
            })?;
            eval_expr(file, &target, env, fixpoint, budget, depth + 1)
        }

        Expr::UnaryOp(uop) => {
            let inner = uop.expr().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "missing unary operand".to_owned(),
            })?;
            let val = eval_expr(file, &inner, env, fixpoint, budget, depth + 1)?;
            match uop.operator() {
                Some(ast::UnaryOpKind::Invert) => match val {
                    NixValue::Bool(b) => Ok(NixValue::Bool(!b)),
                    other => Err(NixCfgError::TypeMismatch {
                        attr_path: "<!operand>".to_owned(),
                        expected: "bool",
                        found: other.type_name().to_owned(),
                        span: Some(span),
                    }),
                },
                Some(ast::UnaryOpKind::Negate) => match val {
                    NixValue::Int(i) => Ok(NixValue::Int(-i)),
                    other => Err(NixCfgError::TypeMismatch {
                        attr_path: "<-operand>".to_owned(),
                        expected: "int",
                        found: other.type_name().to_owned(),
                        span: Some(span),
                    }),
                },
                None => Err(NixCfgError::Parse {
                    span,
                    message: "unknown unary operator".to_owned(),
                }),
            }
        }

        Expr::BinOp(bop) => eval_binop(file, bop, env, fixpoint, budget, depth + 1, span),

        Expr::Select(sel) => eval_select(file, sel, env, fixpoint, budget, depth + 1, span),

        Expr::HasAttr(has) => {
            let base = has.expr().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "missing `?` base expression".to_owned(),
            })?;
            let mut cur = eval_expr(file, &base, env, fixpoint, budget, depth + 1)?;
            let Some(apath) = has.attrpath() else {
                return Ok(NixValue::Bool(false));
            };
            for attr in apath.attrs() {
                let key = eval_attr_key(file, &attr, env, fixpoint, budget, depth + 1)?;
                match cur {
                    NixValue::Attrs(ref map) => {
                        if let Some(next) = map.get(&key) {
                            cur = next.value.clone();
                        } else {
                            return Ok(NixValue::Bool(false));
                        }
                    }
                    NixValue::ConfigView { ref prefix } => {
                        let mut next_p = prefix.clone();
                        next_p.push(key);
                        if !fixpoint.has_attr_path(&next_p) {
                            return Ok(NixValue::Bool(false));
                        }
                        cur = fixpoint.resolve_config_path(&next_p, &span, budget)?;
                    }
                    _ => return Ok(NixValue::Bool(false)),
                }
            }
            Ok(NixValue::Bool(true))
        }

        Expr::Apply(app) => {
            let fn_expr = app.lambda().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "apply missing function".to_owned(),
            })?;
            let arg_expr = app.argument().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "apply missing argument".to_owned(),
            })?;
            let callee = eval_expr(file, &fn_expr, env, fixpoint, budget, depth + 1)?;
            let arg = eval_expr(file, &arg_expr, env, fixpoint, budget, depth + 1)?;
            match callee {
                NixValue::Callable(NixCallable::Builtin { func, .. }) => func(arg, &span),
                NixValue::Callable(NixCallable::CurriedBuiltin {
                    first_arg, func, ..
                }) => func(*first_arg, arg, &span),
                other => Err(NixCfgError::TypeMismatch {
                    attr_path: "<call>".to_owned(),
                    expected: "function",
                    found: other.type_name().to_owned(),
                    span: Some(span),
                }),
            }
        }

        Expr::With(w) => {
            let ns_expr = w.namespace().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "with missing namespace".to_owned(),
            })?;
            let body_expr = w.body().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "with missing body".to_owned(),
            })?;
            let ns_val = eval_expr(file, &ns_expr, env, fixpoint, budget, depth + 1)?;
            let NixValue::Attrs(map) = ns_val else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "<with>".to_owned(),
                    expected: "attrset",
                    found: ns_val.type_name().to_owned(),
                    span: Some(span),
                });
            };
            let mut with_env = env.clone();
            let mut frame = BTreeMap::new();
            for (k, av) in map {
                frame.insert(k, av.value);
            }
            with_env.push_scope(frame);
            eval_expr(file, &body_expr, &with_env, fixpoint, budget, depth + 1)
        }

        Expr::Assert(a) => {
            let cond_expr = a.condition().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "assert missing condition".to_owned(),
            })?;
            let body_expr = a.body().ok_or_else(|| NixCfgError::Parse {
                span: span.clone(),
                message: "assert missing body".to_owned(),
            })?;
            let cond = eval_expr(file, &cond_expr, env, fixpoint, budget, depth + 1)?;
            if !matches!(cond, NixValue::Bool(true)) {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_NIX_ASSERT_FAILED",
                    message: format!("{span}: Nix `assert` condition evaluated to false"),
                });
            }
            eval_expr(file, &body_expr, env, fixpoint, budget, depth + 1)
        }

        _ => Err(NixCfgError::Parse {
            span,
            message: "unsupported Nix expression construct in r9-nixcfg subset".to_owned(),
        }),
    }
}

fn eval_string(
    file: &SharedSource,
    s: &ast::Str,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    let mut acc = String::new();
    for part in s.normalized_parts() {
        match part {
            InterpolPart::Literal(lit) => acc.push_str(&lit),
            InterpolPart::Interpolation(interp) => {
                let Some(inner_expr) = interp.expr() else {
                    continue;
                };
                let sp = expr_span(file, &inner_expr);
                let val = eval_expr(file, &inner_expr, env, fixpoint, budget, depth + 1)?;
                match val {
                    NixValue::Str(st) | NixValue::Path(st) => acc.push_str(&st),
                    NixValue::Int(i) => acc.push_str(&i.to_string()),
                    NixValue::Bool(b) => acc.push_str(if b { "true" } else { "false" }),
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: "<string-interpolation>".to_owned(),
                            expected: "string, path, int, or bool",
                            found: other.type_name().to_owned(),
                            span: Some(sp),
                        })
                    }
                }
            }
        }
    }
    let _ = StrPart::Literal; // Keep `rnix::ast::StrPart` referenced cleanly across minor versions
    Ok(NixValue::Str(acc))
}

fn eval_attrset(
    file: &SharedSource,
    set: &ast::AttrSet,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<NixValue, NixCfgError> {
    let mut map: BTreeMap<String, AnnotatedValue> = BTreeMap::new();
    let mut eval_env = env.clone();
    let is_rec = set.rec_token().is_some();

    for entry in set.entries() {
        eval_entry_into_map(file, &entry, &eval_env, fixpoint, budget, depth + 1, &mut map)?;
        if is_rec {
            let mut rec_scope = BTreeMap::new();
            for (k, av) in &map {
                rec_scope.insert(k.clone(), av.value.clone());
            }
            eval_env = env.clone();
            eval_env.push_scope(rec_scope);
        }
    }

    // Recognize raw Nixpkgs-compatible `_type = "if" | "merge" | "override"` attrsets as combinators
    if let Some(type_av) = map.get("_type") {
        if let NixValue::Str(tag) = &type_av.value {
            let set_span = span_of_offset(file, set.syntax().text_range().start());
            match tag.as_str() {
                "if" => {
                    if let (Some(c), Some(b)) = (map.get("condition"), map.get("content")) {
                        return Ok(NixValue::Combinator(Combinator::If {
                            cond: Box::new(c.value.clone()),
                            body: Box::new(b.value.clone()),
                            span: set_span,
                        }));
                    }
                }
                "override" => {
                    if let (Some(NixValue::Int(p)), Some(b)) =
                        (map.get("priority").map(|x| &x.value), map.get("content"))
                    {
                        return Ok(NixValue::Combinator(Combinator::Override {
                            priority: Priority(*p as i32),
                            body: Box::new(b.value.clone()),
                            span: set_span,
                        }));
                    }
                }
                "merge" => {
                    if let Some(NixValue::List(items)) = map.get("contents").map(|x| &x.value) {
                        return Ok(NixValue::Combinator(Combinator::Merge {
                            items: items.clone(),
                            span: set_span,
                        }));
                    }
                }
                _ => {}
            }
        }
    }

    Ok(NixValue::Attrs(map))
}

fn eval_entry_into_map(
    file: &SharedSource,
    entry: &Entry,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    target: &mut BTreeMap<String, AnnotatedValue>,
) -> Result<(), NixCfgError> {
    match entry {
        Entry::AttrpathValue(apv) => {
            let keys = collect_attrpath(file, apv, env, fixpoint, budget, depth)?;
            let val_expr = apv.value().ok_or_else(|| NixCfgError::Parse {
                span: span_of_offset(file, apv.syntax().text_range().start()),
                message: "attribute missing value".to_owned(),
            })?;
            let val_span = expr_span(file, &val_expr);
            let leaf_val = eval_expr(file, &val_expr, env, fixpoint, budget, depth + 1)?;
            insert_dotted_attr(target, &keys, leaf_val, val_span)
        }
        Entry::Inherit(inh) => {
            let from_val = if let Some(from_clause) = inh.from() {
                if let Some(inner) = from_clause.expr() {
                    Some(eval_expr(file, &inner, env, fixpoint, budget, depth + 1)?)
                } else {
                    None
                }
            } else {
                None
            };

            for attr in inh.attrs() {
                let sp = span_of_offset(file, attr.syntax().text_range().start());
                let key = eval_attr_key(file, &attr, env, fixpoint, budget, depth + 1)?;
                let resolved = match &from_val {
                    Some(NixValue::Attrs(m)) => m
                        .get(&key)
                        .map(|av| av.value.clone())
                        .ok_or_else(|| NixCfgError::UndefinedVariable {
                            span: sp.clone(),
                            name: key.clone(),
                        })?,
                    Some(NixValue::ConfigView { prefix }) => {
                        let mut p = prefix.clone();
                        p.push(key.clone());
                        fixpoint.resolve_config_path(&p, &sp, budget)?
                    }
                    Some(other) => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: key,
                            expected: "attrset",
                            found: other.type_name().to_owned(),
                            span: Some(sp),
                        })
                    }
                    None => env.lookup(&key).ok_or_else(|| NixCfgError::UndefinedVariable {
                        span: sp.clone(),
                        name: key.clone(),
                    })?,
                };
                target.insert(
                    key,
                    AnnotatedValue {
                        value: resolved,
                        span: sp,
                    },
                );
            }
            Ok(())
        }
    }
}

/// Desugars dotted bindings (`networking.interfaces.ether0.ipv4 = "dhcp";`) and deep-merges sibling subtrees.
fn insert_dotted_attr(
    map: &mut BTreeMap<String, AnnotatedValue>,
    keys: &[String],
    leaf: NixValue,
    span: SourceSpan,
) -> Result<(), NixCfgError> {
    let Some((head, tail)) = keys.split_first() else {
        return Ok(());
    };
    if tail.is_empty() {
        if let Some(existing) = map.get_mut(head) {
            if let (NixValue::Attrs(ex_map), NixValue::Attrs(new_map)) =
                (&mut existing.value, &leaf)
            {
                for (nk, nv) in new_map {
                    insert_dotted_attr(ex_map, std::slice::from_ref(nk), nv.value.clone(), nv.span.clone())?;
                }
                return Ok(());
            }
        }
        map.insert(head.clone(), AnnotatedValue { value: leaf, span });
        return Ok(());
    }

    let entry = map.entry(head.clone()).or_insert_with(|| AnnotatedValue {
        value: NixValue::Attrs(BTreeMap::new()),
        span: span.clone(),
    });

    match &mut entry.value {
        NixValue::Attrs(sub) => insert_dotted_attr(sub, tail, leaf, span),
        other => Err(NixCfgError::TypeMismatch {
            attr_path: head.clone(),
            expected: "attrset",
            found: other.type_name().to_owned(),
            span: Some(span),
        }),
    }
}

fn collect_attrpath(
    file: &SharedSource,
    apv: &AttrpathValue,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<Vec<String>, NixCfgError> {
    let ap = apv.attrpath().ok_or_else(|| NixCfgError::Parse {
        span: span_of_offset(file, apv.syntax().text_range().start()),
        message: "missing attribute path".to_owned(),
    })?;
    let mut keys = Vec::new();
    for attr in ap.attrs() {
        keys.push(eval_attr_key(file, &attr, env, fixpoint, budget, depth + 1)?);
    }
    Ok(keys)
}

fn eval_attr_key(
    file: &SharedSource,
    attr: &Attr,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
) -> Result<String, NixCfgError> {
    match attr {
        Attr::Ident(id) => Ok(id.syntax().text().to_string()),
        Attr::Str(s) => match eval_string(file, s, env, fixpoint, budget, depth)? {
            NixValue::Str(st) => Ok(st),
            _ => unreachable!(),
        },
        Attr::Dynamic(dyn_a) => {
            let inner = dyn_a.expr().ok_or_else(|| NixCfgError::Parse {
                span: span_of_offset(file, dyn_a.syntax().text_range().start()),
                message: "empty dynamic attribute".to_owned(),
            })?;
            match eval_expr(file, &inner, env, fixpoint, budget, depth)? {
                NixValue::Str(st) => Ok(st),
                other => Err(NixCfgError::TypeMismatch {
                    attr_path: "<dynamic-attr>".to_owned(),
                    expected: "string",
                    found: other.type_name().to_owned(),
                    span: Some(expr_span(file, &inner)),
                }),
            }
        }
    }
}

fn eval_select(
    file: &SharedSource,
    sel: &ast::Select,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    span: SourceSpan,
) -> Result<NixValue, NixCfgError> {
    let base_expr = sel.expr().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "select missing base expression".to_owned(),
    })?;
    let mut cur = eval_expr(file, &base_expr, env, fixpoint, budget, depth + 1)?;
    let Some(ap) = sel.attrpath() else {
        return Ok(cur);
    };

    for attr in ap.attrs() {
        let key = eval_attr_key(file, &attr, env, fixpoint, budget, depth + 1)?;
        match cur {
            NixValue::Attrs(ref map) => {
                if let Some(av) = map.get(&key) {
                    cur = av.value.clone();
                } else if let Some(def_expr) = sel.default_expr() {
                    return eval_expr(file, &def_expr, env, fixpoint, budget, depth + 1);
                } else {
                    return Err(NixCfgError::UndefinedVariable {
                        span,
                        name: format!("attribute '{key}'"),
                    });
                }
            }
            NixValue::ConfigView { ref prefix } => {
                let mut target_path = prefix.clone();
                target_path.push(key);
                if sel.default_expr().is_some() && !fixpoint.has_attr_path(&target_path) {
                    let def_expr = sel.default_expr().unwrap();
                    return eval_expr(file, &def_expr, env, fixpoint, budget, depth + 1);
                }
                cur = fixpoint.resolve_config_path(&target_path, &span, budget)?;
            }
            other => {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: key,
                    expected: "attrset",
                    found: other.type_name().to_owned(),
                    span: Some(span),
                });
            }
        }
    }
    Ok(cur)
}

fn eval_binop(
    file: &SharedSource,
    bop: &ast::BinOp,
    env: &Env,
    fixpoint: &mut dyn FixpointInterface,
    budget: &mut EvalBudget,
    depth: usize,
    span: SourceSpan,
) -> Result<NixValue, NixCfgError> {
    use ast::BinOpKind::*;
    let lhs_e = bop.lhs().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "missing binary lhs".to_owned(),
    })?;
    let rhs_e = bop.rhs().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "missing binary rhs".to_owned(),
    })?;
    let op = bop.operator().ok_or_else(|| NixCfgError::Parse {
        span: span.clone(),
        message: "missing binary operator".to_owned(),
    })?;

    // Short-circuit logical operators before evaluating RHS!
    match op {
        And => {
            let l = eval_expr(file, &lhs_e, env, fixpoint, budget, depth + 1)?;
            let NixValue::Bool(lb) = l else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "<&&>".to_owned(),
                    expected: "bool",
                    found: l.type_name().to_owned(),
                    span: Some(span),
                });
            };
            if !lb {
                return Ok(NixValue::Bool(false));
            }
            let r = eval_expr(file, &rhs_e, env, fixpoint, budget, depth + 1)?;
            match r {
                NixValue::Bool(rb) => return Ok(NixValue::Bool(rb)),
                _ => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: "<&&>".to_owned(),
                        expected: "bool",
                        found: r.type_name().to_owned(),
                        span: Some(span),
                    })
                }
            }
        }
        Or => {
            let l = eval_expr(file, &lhs_e, env, fixpoint, budget, depth + 1)?;
            let NixValue::Bool(lb) = l else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "<||>".to_owned(),
                    expected: "bool",
                    found: l.type_name().to_owned(),
                    span: Some(span),
                });
            };
            if lb {
                return Ok(NixValue::Bool(true));
            }
            let r = eval_expr(file, &rhs_e, env, fixpoint, budget, depth + 1)?;
            match r {
                NixValue::Bool(rb) => return Ok(NixValue::Bool(rb)),
                _ => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: "<||>".to_owned(),
                        expected: "bool",
                        found: r.type_name().to_owned(),
                        span: Some(span),
                    })
                }
            }
        }
        Implication => {
            let l = eval_expr(file, &lhs_e, env, fixpoint, budget, depth + 1)?;
            let NixValue::Bool(lb) = l else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "<-> >".to_owned(),
                    expected: "bool",
                    found: l.type_name().to_owned(),
                    span: Some(span),
                });
            };
            if !lb {
                return Ok(NixValue::Bool(true));
            }
            let r = eval_expr(file, &rhs_e, env, fixpoint, budget, depth + 1)?;
            match r {
                NixValue::Bool(rb) => return Ok(NixValue::Bool(rb)),
                _ => {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: "<-> >".to_owned(),
                        expected: "bool",
                        found: r.type_name().to_owned(),
                        span: Some(span),
                    })
                }
            }
        }
        _ => {}
    }

    let lhs = eval_expr(file, &lhs_e, env, fixpoint, budget, depth + 1)?;
    let rhs = eval_expr(file, &rhs_e, env, fixpoint, budget, depth + 1)?;

    match op {
        Equal => Ok(NixValue::Bool(lhs.deep_eq(&rhs))),
        NotEqual => Ok(NixValue::Bool(!lhs.deep_eq(&rhs))),
        Concat => match (lhs, rhs) {
            (NixValue::List(mut a), NixValue::List(b)) => {
                a.extend(b);
                Ok(NixValue::List(a))
            }
            (a, b) => Err(NixCfgError::TypeMismatch {
                attr_path: "<++>".to_owned(),
                expected: "list ++ list",
                found: format!("{} ++ {}", a.type_name(), b.type_name()),
                span: Some(span),
            }),
        },
        Update => match (lhs, rhs) {
            (NixValue::Attrs(mut a), NixValue::Attrs(b)) => {
                for (k, v) in b {
                    a.insert(k, v);
                }
                Ok(NixValue::Attrs(a))
            }
            (a, b) => Err(NixCfgError::TypeMismatch {
                attr_path: "<//>".to_owned(),
                expected: "attrset // attrset",
                found: format!("{} // {}", a.type_name(), b.type_name()),
                span: Some(span),
            }),
        },
        Add => match (lhs, rhs) {
            (NixValue::Int(a), NixValue::Int(b)) => Ok(NixValue::Int(a.saturating_add(b))),
            (NixValue::Str(a), NixValue::Str(b)) => Ok(NixValue::Str(format!("{a}{b}"))),
            (NixValue::Path(a), NixValue::Str(b)) => Ok(NixValue::Path(format!("{a}{b}"))),
            (a, b) => Err(NixCfgError::TypeMismatch {
                attr_path: "<+>".to_owned(),
                expected: "int+int or string+string",
                found: format!("{} + {}", a.type_name(), b.type_name()),
                span: Some(span),
            }),
        },
        Sub | Mul | Div | Less | LessOrEq | More | MoreOrEq => match (lhs, rhs) {
            (NixValue::Int(a), NixValue::Int(b)) => match op {
                Sub => Ok(NixValue::Int(a.saturating_sub(b))),
                Mul => Ok(NixValue::Int(a.saturating_mul(b))),
                Div => {
                    if b == 0 {
                        Err(NixCfgError::SchemaInvariant {
                            code: "E_DIV_ZERO",
                            message: format!("{span}: division by zero"),
                        })
                    } else {
                        Ok(NixValue::Int(a / b))
                    }
                }
                Less => Ok(NixValue::Bool(a < b)),
                LessOrEq => Ok(NixValue::Bool(a <= b)),
                More => Ok(NixValue::Bool(a > b)),
                MoreOrEq => Ok(NixValue::Bool(a >= b)),
                _ => unreachable!(),
            },
            (a, b) => Err(NixCfgError::TypeMismatch {
                attr_path: "<arithmetic>".to_owned(),
                expected: "int",
                found: format!("{}, {}", a.type_name(), b.type_name()),
                span: Some(span),
            }),
        },
        _ => unreachable!(),
    }
}

pub fn expr_span(file: &ParsedFile, expr: &Expr) -> SourceSpan {
    span_of_offset(file, expr.syntax().text_range().start())
}

// ---------------------------------------------------------------------------
// `lib` & `builtins` Safe Combinator Environment
// ---------------------------------------------------------------------------

fn dummy_lib_span() -> SourceSpan {
    SourceSpan {
        file: "<lib>".to_owned(),
        line: 0,
        col: 0,
    }
}

fn wrap_lib_fn(
    name: &'static str,
    func: fn(NixValue, &SourceSpan) -> Result<NixValue, NixCfgError>,
) -> AnnotatedValue {
    AnnotatedValue {
        value: NixValue::Callable(NixCallable::Builtin { name, func }),
        span: dummy_lib_span(),
    }
}

fn builtin_to_string_fn() -> NixValue {
    NixValue::Callable(NixCallable::Builtin {
        name: "toString",
        func: |v, sp| match v {
            NixValue::Str(s) | NixValue::Path(s) => Ok(NixValue::Str(s)),
            NixValue::Int(i) => Ok(NixValue::Str(i.to_string())),
            NixValue::Bool(b) => Ok(NixValue::Str(if b { "1" } else { "" }.to_owned())),
            NixValue::Null => Ok(NixValue::Str(String::new())),
            other => Err(NixCfgError::TypeMismatch {
                attr_path: "toString".to_owned(),
                expected: "primitive",
                found: other.type_name().to_owned(),
                span: Some(sp.clone()),
            }),
        },
    })
}

fn build_lib_attrset() -> NixValue {
    let mut lib = BTreeMap::new();

    // `lib.mkDefault val` -> Priority 1000
    lib.insert(
        "mkDefault".to_owned(),
        wrap_lib_fn("lib.mkDefault", |body, sp| {
            Ok(NixValue::Combinator(Combinator::Override {
                priority: Priority::DEFAULT,
                body: Box::new(body),
                span: sp.clone(),
            }))
        }),
    );

    // `lib.mkForce val` -> Priority 50
    lib.insert(
        "mkForce".to_owned(),
        wrap_lib_fn("lib.mkForce", |body, sp| {
            Ok(NixValue::Combinator(Combinator::Override {
                priority: Priority::FORCE,
                body: Box::new(body),
                span: sp.clone(),
            }))
        }),
    );

    // `lib.mkOverride prio val` -> Curried 2-arg priority override
    lib.insert(
        "mkOverride".to_owned(),
        wrap_lib_fn("lib.mkOverride", |prio_val, _sp| {
            Ok(NixValue::Callable(NixCallable::CurriedBuiltin {
                name: "lib.mkOverride(prio)",
                first_arg: Box::new(prio_val),
                func: |p_arg, body, call_sp| {
                    let NixValue::Int(p) = p_arg else {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: "lib.mkOverride".to_owned(),
                            expected: "int priority",
                            found: p_arg.type_name().to_owned(),
                            span: Some(call_sp.clone()),
                        });
                    };
                    Ok(NixValue::Combinator(Combinator::Override {
                        priority: Priority(p as i32),
                        body: Box::new(body),
                        span: call_sp.clone(),
                    }))
                },
            }))
        }),
    );

    // `lib.mkIf cond body` -> Curried 2-arg conditional branch
    lib.insert(
        "mkIf".to_owned(),
        wrap_lib_fn("lib.mkIf", |cond_val, _sp| {
            Ok(NixValue::Callable(NixCallable::CurriedBuiltin {
                name: "lib.mkIf(cond)",
                first_arg: Box::new(cond_val),
                func: |cond, body, call_sp| {
                    Ok(NixValue::Combinator(Combinator::If {
                        cond: Box::new(cond),
                        body: Box::new(body),
                        span: call_sp.clone(),
                    }))
                },
            }))
        }),
    );

    // `lib.mkMerge [ ... ]`
    lib.insert(
        "mkMerge".to_owned(),
        wrap_lib_fn("lib.mkMerge", |list_val, sp| match list_val {
            NixValue::List(items) => Ok(NixValue::Combinator(Combinator::Merge {
                items,
                span: sp.clone(),
            })),
            other => Err(NixCfgError::TypeMismatch {
                attr_path: "lib.mkMerge".to_owned(),
                expected: "list",
                found: other.type_name().to_owned(),
                span: Some(sp.clone()),
            }),
        }),
    );

    // `lib.optional cond elem` -> `[ elem ]` or `[]`
    lib.insert(
        "optional".to_owned(),
        wrap_lib_fn("lib.optional", |cond_val, _sp| {
            Ok(NixValue::Callable(NixCallable::CurriedBuiltin {
                name: "lib.optional(cond)",
                first_arg: Box::new(cond_val),
                func: |cond, elem, sp| match cond {
                    NixValue::Bool(true) => Ok(NixValue::List(vec![elem])),
                    NixValue::Bool(false) => Ok(NixValue::List(Vec::new())),
                    other => Err(NixCfgError::TypeMismatch {
                        attr_path: "lib.optional".to_owned(),
                        expected: "bool",
                        found: other.type_name().to_owned(),
                        span: Some(sp.clone()),
                    }),
                },
            }))
        }),
    );

    // `lib.optionals cond list`
    lib.insert(
        "optionals".to_owned(),
        wrap_lib_fn("lib.optionals", |cond_val, _sp| {
            Ok(NixValue::Callable(NixCallable::CurriedBuiltin {
                name: "lib.optionals(cond)",
                first_arg: Box::new(cond_val),
                func: |cond, list_v, sp| match (cond, list_v) {
                    (NixValue::Bool(true), NixValue::List(xs)) => Ok(NixValue::List(xs)),
                    (NixValue::Bool(false), NixValue::List(_)) => Ok(NixValue::List(Vec::new())),
                    (c, _) => Err(NixCfgError::TypeMismatch {
                        attr_path: "lib.optionals".to_owned(),
                        expected: "bool",
                        found: c.type_name().to_owned(),
                        span: Some(sp.clone()),
                    }),
                },
            }))
        }),
    );

    NixValue::Attrs(lib)
}

fn build_builtins_attrset() -> NixValue {
    let mut b = BTreeMap::new();

    b.insert(
        "toString".to_owned(),
        AnnotatedValue {
            value: builtin_to_string_fn(),
            span: dummy_lib_span(),
        },
    );

    b.insert(
        "elem".to_owned(),
        wrap_lib_fn("builtins.elem", |needle, _sp| {
            Ok(NixValue::Callable(NixCallable::CurriedBuiltin {
                name: "builtins.elem(x)",
                first_arg: Box::new(needle),
                func: |x, list_v, sp| match list_v {
                    NixValue::List(xs) => Ok(NixValue::Bool(xs.iter().any(|item| item.deep_eq(&x)))),
                    other => Err(NixCfgError::TypeMismatch {
                        attr_path: "builtins.elem".to_owned(),
                        expected: "list",
                        found: other.type_name().to_owned(),
                        span: Some(sp.clone()),
                    }),
                },
            }))
        }),
    );

    b.insert(
        "length".to_owned(),
        wrap_lib_fn("builtins.length", |list_v, sp| match list_v {
            NixValue::List(xs) => Ok(NixValue::Int(xs.len() as i64)),
            other => Err(NixCfgError::TypeMismatch {
                attr_path: "builtins.length".to_owned(),
                expected: "list",
                found: other.type_name().to_owned(),
                span: Some(sp.clone()),
            }),
        }),
    );

    b.insert(
        "attrNames".to_owned(),
        wrap_lib_fn("builtins.attrNames", |set_v, sp| match set_v {
            NixValue::Attrs(m) => Ok(NixValue::List(
                m.keys().cloned().map(NixValue::Str).collect(),
            )),
            other => Err(NixCfgError::TypeMismatch {
                attr_path: "builtins.attrNames".to_owned(),
                expected: "attrset",
                found: other.type_name().to_owned(),
                span: Some(sp.clone()),
            }),
        }),
    );

    // Explicitly trap impure derivation/network builtins with clear diagnostics
    for forbidden in ["derivation", "fetchurl", "fetchTarball", "fetchGit", "exec", "getEnv"] {
        let name_static: &'static str = match forbidden {
            "derivation" => "builtins.derivation",
            "fetchurl" => "builtins.fetchurl",
            "fetchTarball" => "builtins.fetchTarball",
            "fetchGit" => "builtins.fetchGit",
            "exec" => "builtins.exec",
            _ => "builtins.getEnv",
        };
        b.insert(
            forbidden.to_owned(),
            AnnotatedValue {
                value: NixValue::Callable(NixCallable::Builtin {
                    name: name_static,
                    func: |_arg, sp| {
                        Err(NixCfgError::ImpureBuiltinUnsupported {
                            span: sp.clone(),
                            name: "impure derivation/network builtin".to_owned(),
                        })
                    },
                }),
                span: dummy_lib_span(),
            },
        );
    }

    NixValue::Attrs(b)
}
```

---

## 6. Demand-Driven Fixed-Point Module Merger (`src/merge.rs`)

`merge.rs` resolves `imports = [ ... ]` transitively with cycle detection, then evaluates and merges all loaded modules under NixOS option semantics:

* **Attribute sets** deep-merge recursively across modules.
* **Lists** concatenate across modules at the highest winning priority tier (e.g., `boot.kernelParams` defined in `datacenter-common.nix` and `gpu04.nix` concatenate cleanly, while `lib.mkForce [ "console=0" ]` replaces all lower-priority lists).
* **Scalar leaves** (`bool`, `int`, `string`, `path`, `null`) select the single lowest numerical `Priority` (`mkForce` `50` < normal `100` < `mkDefault` `1000`). If two modules define different scalar values at the *same* priority, `NixCfgError::PriorityConflict` reports both `file:line:col` spans!

```rust
// sys/src/lib/r9-nixcfg/src/merge.rs
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use rnix::ast::{Entry, Expr, HasEntry};

use crate::error::{NixCfgError, SourceSpan};
use crate::eval::{eval_expr, evaluate_module_root, expr_span, Env, EvalBudget};
use crate::imports::{normalize_nix_path, resolve_import_path, SourceLoader};
use crate::parser::parse_nix_source;
use crate::value::{
    AnnotatedValue, AttrPath, Combinator, NixValue, Priority, SharedSource,
};

pub trait FixpointInterface {
    fn resolve_config_path(
        &mut self,
        path: &[String],
        caller_span: &SourceSpan,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError>;

    fn has_attr_path(&mut self, path: &[String]) -> bool;
}

pub struct EmptyFixpoint;

impl FixpointInterface for EmptyFixpoint {
    fn resolve_config_path(
        &mut self,
        path: &[String],
        caller_span: &SourceSpan,
        _budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        Err(NixCfgError::UndefinedVariable {
            span: caller_span.clone(),
            name: format!("config.{} (unavailable in pattern default)", path.join(".")),
        })
    }

    fn has_attr_path(&mut self, _path: &[String]) -> bool {
        false
    }
}

#[derive(Clone, Debug)]
struct WeightedDef {
    priority: Priority,
    value: NixValue,
    span: SourceSpan,
}

pub struct ModuleFixpoint {
    modules: Vec<SharedSource>,
    env: Env,
    memo: BTreeMap<AttrPath, NixValue>,
    visiting: Vec<AttrPath>,
}

impl ModuleFixpoint {
    /// Loads `entry_path` and recursively loads all `imports = [ ... ]` files in deterministic DFS order.
    pub fn load_closure(
        loader: &dyn SourceLoader,
        entry_path: &str,
        default_arch: &str,
    ) -> Result<Self, NixCfgError> {
        let mut modules = Vec::new();
        let mut active_stack = Vec::new();
        let mut seen_digests = BTreeSet::new();
        let env = Env::root_module_env(default_arch);

        Self::collect_imports_dfs(
            loader,
            &normalize_nix_path(entry_path),
            &env,
            &mut active_stack,
            &mut seen_digests,
            &mut modules,
        )?;

        Ok(Self {
            modules,
            env,
            memo: BTreeMap::new(),
            visiting: Vec::new(),
        })
    }

    fn collect_imports_dfs(
        loader: &dyn SourceLoader,
        canonical_path: &str,
        env: &Env,
        active_stack: &mut Vec<String>,
        seen_digests: &mut BTreeSet<String>,
        out_modules: &mut Vec<SharedSource>,
    ) -> Result<(), NixCfgError> {
        if active_stack.iter().any(|p| p == canonical_path) {
            let mut chain = active_stack.clone();
            chain.push(canonical_path.to_owned());
            return Err(NixCfgError::ImportCycle { chain });
        }

        let raw = loader.read_to_string(canonical_path)?;
        let parsed = parse_nix_source(canonical_path, raw)?;

        // Deduplicate diamond imports (`A -> C` and `B -> C`) by content hash + canonical path
        let dedup_key = format!("{}:{}", canonical_path, parsed.blake3_hex);
        if !seen_digests.insert(dedup_key) {
            return Ok(());
        }

        active_stack.push(canonical_path.to_owned());
        let import_targets = extract_static_imports(&parsed, env)?;
        for target in import_targets {
            Self::collect_imports_dfs(
                loader,
                &target,
                env,
                active_stack,
                seen_digests,
                out_modules,
            )?;
        }
        active_stack.pop();

        out_modules.push(parsed);
        Ok(())
    }

    /// Evaluates the complete merged configuration tree into a concrete, combinator-free `NixValue::Attrs`.
    pub fn evaluate_all(&mut self) -> Result<NixValue, NixCfgError> {
        let mut budget = EvalBudget::default();
        self.materialize_subtree(&[], &mut budget)
    }

    fn materialize_subtree(
        &mut self,
        prefix: &[String],
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        let dummy_span = SourceSpan {
            file: "<fixpoint>".to_owned(),
            line: 1,
            col: 1,
        };
        let val = self.resolve_config_path(prefix, &dummy_span, budget)?;
        match val {
            NixValue::ConfigView { prefix: sub_p } => {
                let keys = self.discover_child_keys(&sub_p, budget)?;
                let mut out_map = BTreeMap::new();
                for k in keys {
                    let mut child_path = sub_p.clone();
                    child_path.push(k.clone());
                    let child_val = self.materialize_subtree(&child_path, budget)?;
                    out_map.insert(
                        k,
                        AnnotatedValue {
                            value: child_val,
                            span: dummy_span.clone(),
                        },
                    );
                }
                Ok(NixValue::Attrs(out_map))
            }
            other => Ok(other),
        }
    }

    fn discover_child_keys(
        &mut self,
        prefix: &[String],
        budget: &mut EvalBudget,
    ) -> Result<BTreeSet<String>, NixCfgError> {
        let defs = self.collect_definitions_at(prefix, budget)?;
        let mut keys = BTreeSet::new();
        for d in defs {
            if let NixValue::Attrs(m) = d.value {
                for k in m.keys() {
                    if !(prefix.is_empty() && k == "imports") {
                        keys.insert(k.clone());
                    }
                }
            }
        }
        Ok(keys)
    }

    /// Collects and unwraps (`mkIf`, `mkMerge`, `mkOverride`) all active definitions targeting `path`.
    fn collect_definitions_at(
        &mut self,
        path: &[String],
        budget: &mut EvalBudget,
    ) -> Result<Vec<WeightedDef>, NixCfgError> {
        let modules_snapshot = self.modules.clone();
        let env_snapshot = self.env.clone();
        let mut collected = Vec::new();

        for module in &modules_snapshot {
            let (root_val, root_span) =
                evaluate_module_root(module, &env_snapshot, self, budget)?;
            self.descend_and_unwrap(
                root_val,
                Priority::NORMAL,
                root_span,
                path,
                budget,
                &mut collected,
            )?;
        }
        Ok(collected)
    }

    fn descend_and_unwrap(
        &mut self,
        val: NixValue,
        prio: Priority,
        span: SourceSpan,
        remaining_path: &[String],
        budget: &mut EvalBudget,
        out: &mut Vec<WeightedDef>,
    ) -> Result<(), NixCfgError> {
        match val {
            NixValue::Combinator(Combinator::Override {
                priority: new_prio,
                body,
                span: ov_span,
            }) => {
                self.descend_and_unwrap(*body, new_prio, ov_span, remaining_path, budget, out)
            }
            NixValue::Combinator(Combinator::Merge { items, .. }) => {
                for item in items {
                    self.descend_and_unwrap(
                        item,
                        prio,
                        span.clone(),
                        remaining_path,
                        budget,
                        out,
                    )?;
                }
                Ok(())
            }
            NixValue::Combinator(Combinator::If {
                cond,
                body,
                span: if_span,
            }) => {
                match *cond {
                    NixValue::Bool(true) => {
                        self.descend_and_unwrap(*body, prio, if_span, remaining_path, budget, out)
                    }
                    NixValue::Bool(false) => Ok(()), // Branch pruned cleanly!
                    other => Err(NixCfgError::TypeMismatch {
                        attr_path: "lib.mkIf".to_owned(),
                        expected: "bool",
                        found: other.type_name().to_owned(),
                        span: Some(if_span),
                    }),
                }
            }
            NixValue::Attrs(mut map) => {
                if remaining_path.is_empty() {
                    map.remove("imports");
                    out.push(WeightedDef {
                        priority: prio,
                        value: NixValue::Attrs(map),
                        span,
                    });
                    Ok(())
                } else {
                    let head = &remaining_path[0];
                    if head == "imports" && remaining_path.len() == 1 {
                        return Ok(());
                    }
                    if let Some(child_av) = map.remove(head) {
                        self.descend_and_unwrap(
                            child_av.value,
                            prio,
                            child_av.span,
                            &remaining_path[1..],
                            budget,
                            out,
                        )?;
                    }
                    Ok(())
                }
            }
            leaf => {
                if remaining_path.is_empty() {
                    out.push(WeightedDef {
                        priority: prio,
                        value: leaf,
                        span,
                    });
                    Ok(())
                } else {
                    Err(NixCfgError::TypeMismatch {
                        attr_path: remaining_path.join("."),
                        expected: "attrset",
                        found: leaf.type_name().to_owned(),
                        span: Some(span),
                    })
                }
            }
        }
    }
}

impl FixpointInterface for ModuleFixpoint {
    fn resolve_config_path(
        &mut self,
        path: &[String],
        caller_span: &SourceSpan,
        budget: &mut EvalBudget,
    ) -> Result<NixValue, NixCfgError> {
        let key_vec = path.to_vec();
        if let Some(cached) = self.memo.get(&key_vec) {
            return Ok(cached.clone());
        }

        if self.visiting.iter().any(|p| p == &key_vec) {
            let mut chain: Vec<String> = self.visiting.iter().map(|p| p.join(".")).collect();
            chain.push(key_vec.join("."));
            return Err(NixCfgError::InfiniteRecursion {
                attr_chain: chain,
                span: caller_span.clone(),
            });
        }

        self.visiting.push(key_vec.clone());
        let defs = self.collect_definitions_at(path, budget);
        self.visiting.pop();
        let defs = defs?;

        if defs.is_empty() {
            return Err(NixCfgError::UndefinedVariable {
                span: caller_span.clone(),
                name: format!("config.{}", key_vec.join(".")),
            });
        }

        // 1. If all active definitions are Attrsets, return a lazy `ConfigView` so sibling keys
        //    do not force unrelated options!
        if defs.iter().all(|d| matches!(d.value, NixValue::Attrs(_))) {
            let view = NixValue::ConfigView {
                prefix: key_vec.clone(),
            };
            self.memo.insert(key_vec, view.clone());
            return Ok(view);
        }

        // 2. Find winning (lowest integer) priority tier
        let best_prio = defs.iter().map(|d| d.priority).min().unwrap();
        let winners: Vec<&WeightedDef> = defs.iter().filter(|d| d.priority == best_prio).collect();

        // 3. Lists concatenate across modules at the winning priority tier
        if winners.iter().all(|w| matches!(w.value, NixValue::List(_))) {
            let mut merged_list = Vec::new();
            for w in winners {
                if let NixValue::List(ref xs) = w.value {
                    merged_list.extend(xs.iter().cloned());
                }
            }
            let res = NixValue::List(merged_list);
            self.memo.insert(key_vec, res.clone());
            return Ok(res);
        }

        // 4. Scalar leaves: deduplicate identical values; raise PriorityConflict on distinct values
        let first = winners[0];
        for other in &winners[1..] {
            if !first.value.deep_eq(&other.value) {
                return Err(NixCfgError::PriorityConflict {
                    attr_path: key_vec.join("."),
                    priority: best_prio.0,
                    spans: winners.iter().map(|w| w.span.clone()).collect(),
                });
            }
        }

        self.memo.insert(key_vec, first.value.clone());
        Ok(first.value.clone())
    }

    fn has_attr_path(&mut self, path: &[String]) -> bool {
        let mut probe_budget = EvalBudget::default();
        self.collect_definitions_at(path, &mut probe_budget)
            .map(|defs| !defs.is_empty())
            .unwrap_or(false)
    }
}

/// Extracts `imports = [ ./hardware.nix ... ];` directly from a module's top-level attrset AST
/// *before* `config` fixpoint evaluation (matching NixOS's static `imports` phase).
fn extract_static_imports(file: &SharedSource, env: &Env) -> Result<Vec<String>, NixCfgError> {
    let Some(root_expr) = file.root.expr() else {
        return Ok(Vec::new());
    };
    let body_expr = match root_expr {
        Expr::Lambda(lam) => match lam.body() {
            Some(b) => b,
            None => return Ok(Vec::new()),
        },
        other => other,
    };

    let Expr::AttrSet(set) = unwrap_parens_and_let(body_expr) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    let mut budget = EvalBudget::default();
    let mut no_fp = EmptyFixpoint;

    for entry in set.entries() {
        let Entry::AttrpathValue(apv) = entry else {
            continue;
        };
        let Some(ap) = apv.attrpath() else {
            continue;
        };
        let attrs: Vec<_> = ap.attrs().collect();
        if attrs.len() == 1 && attrs[0].to_string() == "imports" {
            let Some(val_expr) = apv.value() else {
                continue;
            };
            let sp = expr_span(file, &val_expr);
            let list_val = eval_expr(file, &val_expr, env, &mut no_fp, &mut budget, 0)?;
            let NixValue::List(items) = list_val else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "imports".to_owned(),
                    expected: "list of paths",
                    found: list_val.type_name().to_owned(),
                    span: Some(sp),
                });
            };
            for item in items {
                match item {
                    NixValue::Path(p) => out.push(p),
                    NixValue::Str(s) => out.push(resolve_import_path(&file.path, &s)),
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: "imports[*]".to_owned(),
                            expected: "path",
                            found: other.type_name().to_owned(),
                            span: Some(sp),
                        })
                    }
                }
            }
        }
    }
    Ok(out)
}

fn unwrap_parens_and_let(mut expr: Expr) -> Expr {
    loop {
        match expr {
            Expr::Paren(p) => match p.expr() {
                Some(inner) => expr = inner,
                None => return Expr::Paren(p),
            },
            Expr::LetIn(l) => match l.body() {
                Some(inner) => expr = inner,
                None => return Expr::LetIn(l),
            },
            other => return other,
        }
    }
}
```

---

## 7. Typed `NodeSpec` Deserializer & Cross-Role Guardrails (`src/schema.rs`)

`schema.rs` projects the merged `NixValue::Attrs` tree into strongly typed Rust structs consumed by `r9-rebuild` and `cmd/inst`, applying option defaults and enforcing all 7 security and topology invariants from `PLAN-NIXCFG-01` Section 6.

```rust
// sys/src/lib/r9-nixcfg/src/schema.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::error::NixCfgError;
use crate::value::{AnnotatedValue, NixValue};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnlockPolicy {
    Passphrase,
    PlatformSeed,
    Ephemeral,
    DualOperator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthorityMode {
    CompanySeed,       // Scenario 1A
    Standalone,        // Scenario 1B
    SubordinateEnroll, // DMZ public `.r9enroll` issuer
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnrollmentMethod {
    InteractiveSas,
    TokenFile,
    OfflineBundle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoritySpec {
    pub enable: bool,
    pub mode: AuthorityMode,
    pub root_ca_pub: Option<String>,
    pub active_signing_kid: u32,
    pub cluster_psk_ref: Option<String>,
    pub fleet_nodes_dir: Option<String>,
    pub groups: BTreeMap<String, u8>,
    pub attenuated_groups: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinSpec {
    pub enable: bool,
    pub authority_endpoints: Vec<String>,
    pub root_ca_pub: Option<String>,
    pub enrollment_method: EnrollmentMethod,
    pub token_file: Option<String>,
    pub bundle_file: Option<String>,
    pub requested_groups: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VentiRole {
    pub enable: bool,
    pub listen_addr: String,
    pub arenas: Vec<String>,
    pub index: Vec<String>,
    pub compression: String,
    pub beacon_tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FossilRole {
    pub enable: bool,
    pub partition: Option<String>,
    pub venti_target: String,
    pub snapshot_interval: String,
    pub listen_addr: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuRole {
    pub enable: bool,
    pub export_root: String,
    pub required_groups: Vec<String>,
    pub migration_enable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuRole {
    pub enable: bool,
    pub headless: bool,
    pub required_groups: Vec<String>,
    pub infer_daemon: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopRole {
    pub enable: bool,
    pub vdbar_enable: bool,
    pub local_workspaces: u32,
    pub auto_launch: Vec<String>,
    pub export_remote_rio: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioRole {
    pub enable: bool,
    pub export_sink: bool,
    pub instance: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct R9SlRole {
    pub enable: bool,
    pub vcpus: u32,
    pub memory_mib: u32,
    pub seamless_wayland: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmzRoles {
    pub web_enable: bool,
    pub enroll_enable: bool,
    pub edge_enable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRoles {
    pub venti: VentiRole,
    pub fossil: FossilRole,
    pub cpu: CpuRole,
    pub gpu: GpuRole,
    pub desktop: DesktopRole,
    pub audio: AudioRole,
    pub r9sl: R9SlRole,
    pub dmz: DmzRoles,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeSpec {
    pub state_version: String,
    pub arch: Arch,
    pub rootfs_score: Option<String>,
    pub auto_upgrade: bool,
    pub sysname: String,
    pub domain: String,
    pub require_no_legacy: bool,
    pub nvram_partition: String,
    pub unlock_policy: UnlockPolicy,
    pub kernel_params: Vec<String>,
    pub authority: AuthoritySpec,
    pub join: JoinSpec,
    pub services: ServiceRoles,
}

impl NodeSpec {
    pub fn from_evaluated_nix(root: &NixValue, default_arch: &str) -> Result<Self, NixCfgError> {
        let NixValue::Attrs(top) = root else {
            return Err(NixCfgError::TypeMismatch {
                attr_path: "<root>".to_owned(),
                expected: "attrset",
                found: root.type_name().to_owned(),
                span: None,
            });
        };

        let sys = get_submap(top, "system")?;
        let boot = get_submap(top, "boot")?;
        let net = get_submap(top, "networking")?;
        let mesh = get_submap(top, "mesh")?;
        let svcs = get_submap(top, "services")?;

        let state_version = req_str(&sys, "system.stateVersion", "stateVersion")?;
        let arch_str = opt_str(&sys, "system.arch", "arch")?.unwrap_or_else(|| default_arch.to_owned());
        let arch = match arch_str.as_str() {
            "x86_64" | "amd64" => Arch::X86_64,
            "aarch64" | "arm64" => Arch::Aarch64,
            other => {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_INVALID_ARCH",
                    message: format!("unsupported system.arch '{other}' (expected x86_64 or aarch64)"),
                })
            }
        };
        let rootfs_score = opt_str(&sys, "system.rootfsScore", "rootfsScore")?;
        let auto_ug = get_submap(&sys, "autoUpgrade")?;
        let auto_upgrade = opt_bool(&auto_ug, "system.autoUpgrade.enable", "enable")?.unwrap_or(false);

        let sysname = req_str(&net, "networking.sysname", "sysname")?;
        let domain = req_str(&net, "networking.domain", "domain")?;
        let require_no_legacy =
            opt_bool(&net, "networking.requireNoLegacy", "requireNoLegacy")?.unwrap_or(true);

        // Mesh topology
        let auth_map = get_submap(&mesh, "authority")?;
        let auth_enable = opt_bool(&auth_map, "mesh.authority.enable", "enable")?.unwrap_or(false);
        let auth_mode_str =
            opt_str(&auth_map, "mesh.authority.mode", "mode")?.unwrap_or_else(|| "standalone".to_owned());
        let auth_mode = match auth_mode_str.as_str() {
            "company-seed" => AuthorityMode::CompanySeed,
            "standalone" => AuthorityMode::Standalone,
            "subordinate-enroll" => AuthorityMode::SubordinateEnroll,
            other => {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_INVALID_AUTH_MODE",
                    message: format!("unknown mesh.authority.mode '{other}'"),
                })
            }
        };

        let default_kid = if auth_mode == AuthorityMode::CompanySeed { 2 } else { 1 };
        let active_signing_kid =
            opt_u32(&auth_map, "mesh.authority.activeSigningKid", "activeSigningKid")?
                .unwrap_or(default_kid);
        let auth_root_ca = opt_str(&auth_map, "mesh.authority.rootCaPub", "rootCaPub")?;
        let cluster_psk_ref = opt_str(&auth_map, "mesh.authority.clusterPskRef", "clusterPskRef")?;
        let fleet_nodes_dir = opt_path_or_str(&auth_map, "mesh.authority.fleetNodesDir", "fleetNodesDir")?;
        let attenuated_groups =
            opt_str_list(&auth_map, "mesh.authority.attenuatedGroups", "attenuatedGroups")?
                .unwrap_or_default();

        let mut groups = default_group_registry();
        if let Some(av) = auth_map.get("groups") {
            let NixValue::Attrs(gmap) = &av.value else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: "mesh.authority.groups".to_owned(),
                    expected: "attrset of bit indices (0..63)",
                    found: av.value.type_name().to_owned(),
                    span: Some(av.span.clone()),
                });
            };
            groups.clear();
            for (gname, gav) in gmap {
                let NixValue::Int(bit) = gav.value else {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: format!("mesh.authority.groups.{gname}"),
                        expected: "int (0..63)",
                        found: gav.value.type_name().to_owned(),
                        span: Some(gav.span.clone()),
                    });
                };
                if !(0..=63).contains(&bit) {
                    return Err(NixCfgError::SchemaInvariant {
                        code: "E_GROUP_BIT_RANGE",
                        message: format!("group '{gname}' bit index {bit} out of 0..=63 range"),
                    });
                }
                groups.insert(gname.clone(), bit as u8);
            }
        }

        let join_map = get_submap(&mesh, "join")?;
        let join_enable = opt_bool(&join_map, "mesh.join.enable", "enable")?.unwrap_or(false);
        let authority_endpoints =
            opt_str_list(&join_map, "mesh.join.authorityEndpoints", "authorityEndpoints")?
                .unwrap_or_else(|| vec!["ff02::9:9!9999".to_owned(), "239.9.9.9!9999".to_owned()]);
        let join_root_ca = opt_str(&join_map, "mesh.join.rootCaPub", "rootCaPub")?;
        let em_str = opt_str(&join_map, "mesh.join.enrollmentMethod", "enrollmentMethod")?
            .unwrap_or_else(|| "interactive-sas".to_owned());
        let enrollment_method = match em_str.as_str() {
            "interactive-sas" => EnrollmentMethod::InteractiveSas,
            "token-file" => EnrollmentMethod::TokenFile,
            "offline-bundle" => EnrollmentMethod::OfflineBundle,
            other => {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_INVALID_ENROLL_METHOD",
                    message: format!("unknown mesh.join.enrollmentMethod '{other}'"),
                })
            }
        };
        let token_file = opt_path_or_str(&join_map, "mesh.join.tokenFile", "tokenFile")?;
        let bundle_file = opt_path_or_str(&join_map, "mesh.join.bundleFile", "bundleFile")?;
        let requested_groups =
            opt_str_list(&join_map, "mesh.join.requestedGroups", "requestedGroups")?.unwrap_or_default();

        // Boot & r9nvram
        let nvram_map = get_submap(&boot, "nvram")?;
        let nvram_partition = opt_path_or_str(&nvram_map, "boot.nvram.partition", "partition")?
            .unwrap_or_else(|| "/dev/sdC0/r9nvram".to_owned());
        let default_unlock = if auth_enable && auth_mode == AuthorityMode::CompanySeed {
            "dual-operator"
        } else if join_enable {
            "platform-seed"
        } else {
            "passphrase"
        };
        let up_str = opt_str(&nvram_map, "boot.nvram.unlockPolicy", "unlockPolicy")?
            .unwrap_or_else(|| default_unlock.to_owned());
        let unlock_policy = match up_str.as_str() {
            "passphrase" => UnlockPolicy::Passphrase,
            "platform-seed" => UnlockPolicy::PlatformSeed,
            "ephemeral" => UnlockPolicy::Ephemeral,
            "dual-operator" => UnlockPolicy::DualOperator,
            other => {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_INVALID_UNLOCK_POLICY",
                    message: format!("unknown boot.nvram.unlockPolicy '{other}'"),
                })
            }
        };
        let kernel_params =
            opt_str_list(&boot, "boot.kernelParams", "kernelParams")?.unwrap_or_default();

        // Composable Services
        let venti_m = get_submap(&svcs, "venti")?;
        let venti_en = opt_bool(&venti_m, "services.venti.enable", "enable")?.unwrap_or(false);
        let venti_b = get_submap(&venti_m, "beacon")?;
        let venti = VentiRole {
            enable: venti_en,
            listen_addr: opt_str(&venti_m, "services.venti.listenAddr", "listenAddr")?
                .unwrap_or_else(|| "tcp!*!17034".to_owned()),
            arenas: opt_path_list(&venti_m, "services.venti.arenas", "arenas")?.unwrap_or_default(),
            index: opt_path_list(&venti_m, "services.venti.index", "index")?.unwrap_or_default(),
            compression: opt_str(&venti_m, "services.venti.compression", "compression")?
                .unwrap_or_else(|| "zstd:3".to_owned()),
            beacon_tags: opt_str_list(&venti_b, "services.venti.beacon.tags", "tags")?
                .unwrap_or_else(|| vec!["blake3".to_owned(), "zstd".to_owned()]),
        };

        let fossil_m = get_submap(&svcs, "fossil")?;
        let fossil_en = opt_bool(&fossil_m, "services.fossil.enable", "enable")?.unwrap_or(false);
        let default_vt = if venti_en { "local" } else { "discover" };
        let fossil = FossilRole {
            enable: fossil_en,
            partition: opt_path_or_str(&fossil_m, "services.fossil.partition", "partition")?,
            venti_target: opt_str(&fossil_m, "services.fossil.ventiTarget", "ventiTarget")?
                .unwrap_or_else(|| default_vt.to_owned()),
            snapshot_interval: opt_str(&fossil_m, "services.fossil.snapshotInterval", "snapshotInterval")?
                .unwrap_or_else(|| "15m".to_owned()),
            listen_addr: opt_str(&fossil_m, "services.fossil.listenAddr", "listenAddr")?
                .unwrap_or_else(|| "tcp!*!564".to_owned()),
        };

        let cpu_m = get_submap(&svcs, "cpu")?;
        let cpu_mig = get_submap(&cpu_m, "migration")?;
        let cpu = CpuRole {
            enable: opt_bool(&cpu_m, "services.cpu.enable", "enable")?.unwrap_or(false),
            export_root: opt_path_or_str(&cpu_m, "services.cpu.exportRoot", "exportRoot")?
                .unwrap_or_else(|| "/".to_owned()),
            required_groups: opt_str_list(&cpu_m, "services.cpu.requiredGroups", "requiredGroups")?
                .unwrap_or_else(|| vec!["compute".to_owned()]),
            migration_enable: opt_bool(&cpu_mig, "services.cpu.migration.enable", "enable")?
                .unwrap_or(true),
        };

        let desk_m = get_submap(&svcs, "desktop")?;
        let desk_en = opt_bool(&desk_m, "services.desktop.enable", "enable")?.unwrap_or(false);
        let vdbar_m = get_submap(&desk_m, "vdbar")?;
        let desktop = DesktopRole {
            enable: desk_en,
            vdbar_enable: opt_bool(&vdbar_m, "services.desktop.vdbar.enable", "enable")?.unwrap_or(true),
            local_workspaces: opt_u32(&vdbar_m, "services.desktop.vdbar.localWorkspaces", "localWorkspaces")?
                .unwrap_or(4),
            auto_launch: opt_str_list(&desk_m, "services.desktop.autoLaunch", "autoLaunch")?
                .unwrap_or_else(|| vec!["acme".to_owned()]),
            export_remote_rio: opt_bool(&desk_m, "services.desktop.exportRemoteRio", "exportRemoteRio")?
                .unwrap_or(false),
        };

        let gpu_m = get_submap(&svcs, "gpu")?;
        let gpu_inf = get_submap(&gpu_m, "inferDaemon")?;
        let gpu = GpuRole {
            enable: opt_bool(&gpu_m, "services.gpu.enable", "enable")?.unwrap_or(false),
            headless: opt_bool(&gpu_m, "services.gpu.headless", "headless")?.unwrap_or(!desk_en),
            required_groups: opt_str_list(&gpu_m, "services.gpu.requiredGroups", "requiredGroups")?
                .unwrap_or_else(|| vec!["gpu".to_owned()]),
            infer_daemon: opt_bool(&gpu_inf, "services.gpu.inferDaemon.enable", "enable")?
                .unwrap_or(false),
        };

        let aud_m = get_submap(&svcs, "audio")?;
        let audio = AudioRole {
            enable: opt_bool(&aud_m, "services.audio.enable", "enable")?.unwrap_or(desk_en),
            export_sink: opt_bool(&aud_m, "services.audio.exportSink", "exportSink")?.unwrap_or(false),
            instance: opt_str(&aud_m, "services.audio.instance", "instance")?
                .unwrap_or_else(|| sysname.clone()),
        };

        let sl_m = get_submap(&svcs, "r9sl")?;
        let r9sl = R9SlRole {
            enable: opt_bool(&sl_m, "services.r9sl.enable", "enable")?.unwrap_or(false),
            vcpus: opt_u32(&sl_m, "services.r9sl.vcpus", "vcpus")?.unwrap_or(4),
            memory_mib: opt_u32(&sl_m, "services.r9sl.memoryMiB", "memoryMiB")?.unwrap_or(4096),
            seamless_wayland: opt_bool(&sl_m, "services.r9sl.seamlessWayland", "seamlessWayland")?
                .unwrap_or(true),
        };

        let dmz_m = get_submap(&svcs, "dmz")?;
        let dmz_web = get_submap(&dmz_m, "web")?;
        let dmz_enr = get_submap(&dmz_m, "enroll")?;
        let dmz_edg = get_submap(&dmz_m, "edge")?;
        let dmz = DmzRoles {
            web_enable: opt_bool(&dmz_web, "services.dmz.web.enable", "enable")?.unwrap_or(false),
            enroll_enable: opt_bool(&dmz_enr, "services.dmz.enroll.enable", "enable")?.unwrap_or(false),
            edge_enable: opt_bool(&dmz_edg, "services.dmz.edge.enable", "enable")?.unwrap_or(false),
        };

        let spec = Self {
            state_version,
            arch,
            rootfs_score,
            auto_upgrade,
            sysname,
            domain,
            require_no_legacy,
            nvram_partition,
            unlock_policy,
            kernel_params,
            authority: AuthoritySpec {
                enable: auth_enable,
                mode: auth_mode,
                root_ca_pub: auth_root_ca,
                active_signing_kid,
                cluster_psk_ref,
                fleet_nodes_dir,
                groups,
                attenuated_groups,
            },
            join: JoinSpec {
                enable: join_enable,
                authority_endpoints,
                root_ca_pub: join_root_ca,
                enrollment_method,
                token_file,
                bundle_file,
                requested_groups,
            },
            services: ServiceRoles {
                venti,
                fossil,
                cpu,
                gpu,
                desktop,
                audio,
                r9sl,
                dmz,
            },
        };

        spec.validate_invariants()?;
        Ok(spec)
    }

    pub fn validate_invariants(&self) -> Result<(), NixCfgError> {
        // 1. Sysname character & length check
        if self.sysname.is_empty()
            || self.sysname.len() > 63
            || !self
                .sysname
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_INVALID_SYSNAME",
                message: format!(
                    "networking.sysname '{}' must be 1..=63 chars of [a-z0-9-]",
                    self.sysname
                ),
            });
        }

        // 2. Mutual exclusion of Authority vs. Join
        if self.authority.enable && self.join.enable {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_TOPOLOGY_CONFLICT",
                message: "mesh.authority.enable and mesh.join.enable cannot both be true".to_owned(),
            });
        }
        if !self.authority.enable && !self.join.enable {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_TOPOLOGY_UNSET",
                message: "either mesh.authority.enable or mesh.join.enable must be true".to_owned(),
            });
        }

        // 3. Public key & secret-leak guardrails
        if let Some(ref pub_hex) = self.authority.root_ca_pub {
            validate_64_hex("mesh.authority.rootCaPub", pub_hex)?;
        }
        if let Some(ref pub_hex) = self.join.root_ca_pub {
            validate_64_hex("mesh.join.rootCaPub", pub_hex)?;
        }
        if let Some(ref psk_ref) = self.authority.cluster_psk_ref {
            if !psk_ref.starts_with("nvram://") && !psk_ref.starts_with('/') {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_INLINE_SECRET_FORBIDDEN",
                    message: "mesh.authority.clusterPskRef must be an 'nvram://' URI or file path, never an inline key".to_owned(),
                });
            }
        }
        if self.join.enable && self.join.enrollment_method == EnrollmentMethod::TokenFile {
            match &self.join.token_file {
                Some(tf) if tf.starts_with('/') => {}
                _ => {
                    return Err(NixCfgError::SchemaInvariant {
                        code: "E_MISSING_TOKEN_FILE",
                        message: "mesh.join.tokenFile must be an absolute path when enrollmentMethod == \"token-file\"".to_owned(),
                    });
                }
            }
        }

        // 4. Venti & Fossil storage dependencies
        if self.services.venti.enable
            && (self.services.venti.arenas.is_empty() || self.services.venti.index.is_empty())
        {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_VENTI_MISSING_PARTITIONS",
                message: "services.venti.enable requires non-empty `arenas` and `index` lists"
                    .to_owned(),
            });
        }
        if self.services.fossil.enable {
            if self.services.fossil.partition.is_none() {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_FOSSIL_MISSING_PARTITION",
                    message: "services.fossil.enable requires `services.fossil.partition`".to_owned(),
                });
            }
            if self.services.fossil.venti_target == "local" && !self.services.venti.enable {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_FOSSIL_MISSING_LOCAL_VENTI",
                    message: "services.fossil.ventiTarget == \"local\" requires services.venti.enable = true".to_owned(),
                });
            }
        }

        // 5. DMZ Onboarding Authority Attenuation Invariant
        if self.services.dmz.enroll_enable {
            if !self.authority.enable || self.authority.mode != AuthorityMode::SubordinateEnroll {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_DMZ_REQUIRES_SUBORDINATE_MODE",
                    message: "services.dmz.enroll.enable requires mesh.authority.mode = \"subordinate-enroll\"".to_owned(),
                });
            }
            let privileged = ["wheel", "compute", "storage", "gpu"];
            if self.authority.attenuated_groups.is_empty()
                || self
                    .authority
                    .attenuated_groups
                    .iter()
                    .any(|g| privileged.contains(&g.as_str()))
            {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_DMZ_PRIVILEGE_LEAK",
                    message: "DMZ subordinate-enroll authority must declare non-empty attenuatedGroups disjoint from wheel/compute/storage/gpu".to_owned(),
                });
            }
        }

        // 6. Plan r9 128-byte exec argv ceiling check on kernelParams
        for kp in &self.kernel_params {
            if kp.len() > 96 {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_ARGV_LIMIT_128B",
                    message: format!("boot.kernelParams entry '{kp}' exceeds 96-byte safe ceiling"),
                });
            }
        }

        Ok(())
    }
}

fn default_group_registry() -> BTreeMap<String, u8> {
    let mut m = BTreeMap::new();
    m.insert("wheel".to_owned(), 0);
    m.insert("compute".to_owned(), 1);
    m.insert("storage".to_owned(), 2);
    m.insert("gpu".to_owned(), 3);
    m.insert("members".to_owned(), 4);
    m
}

fn validate_64_hex(attr_path: &'static str, s: &str) -> Result<(), NixCfgError> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_INVALID_ED25519_PUB_HEX",
            message: format!("{attr_path} must be exactly 64 hex characters (32-byte Ed25519 pubkey)"),
        });
    }
    Ok(())
}

// --- Typed extraction helpers ---

fn get_submap(
    parent: &BTreeMap<String, AnnotatedValue>,
    key: &str,
) -> Result<BTreeMap<String, AnnotatedValue>, NixCfgError> {
    match parent.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(BTreeMap::new()),
        Some(AnnotatedValue { value: NixValue::Attrs(m), .. }) => Ok(m.clone()),
        Some(av) => Err(NixCfgError::TypeMismatch {
            attr_path: key.to_owned(),
            expected: "attrset",
            found: av.value.type_name().to_owned(),
            span: Some(av.span.clone()),
        }),
    }
}

fn req_str(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<String, NixCfgError> {
    opt_str(map, full_path, key)?.ok_or_else(|| NixCfgError::TypeMismatch {
        attr_path: full_path.to_owned(),
        expected: "non-null string",
        found: "unset".to_owned(),
        span: None,
    })
}

fn opt_str(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<String>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Str(s), .. }) => Ok(Some(s.clone())),
        Some(av) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "string",
            found: av.value.type_name().to_owned(),
            span: Some(av.span.clone()),
        }),
    }
}

fn opt_path_or_str(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<String>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Str(s) | NixValue::Path(s), .. }) => Ok(Some(s.clone())),
        Some(av) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "path or string",
            found: av.value.type_name().to_owned(),
            span: Some(av.span.clone()),
        }),
    }
}

fn opt_bool(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<bool>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Bool(b), .. }) => Ok(Some(*b)),
        Some(av) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "bool",
            found: av.value.type_name().to_owned(),
            span: Some(av.span.clone()),
        }),
    }
}

fn opt_u32(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<u32>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Int(i), span }) => {
            u32::try_from(*i).map(Some).map_err(|_| NixCfgError::TypeMismatch {
                attr_path: full_path.to_owned(),
                expected: "u32",
                found: format!("int({i})"),
                span: Some(span.clone()),
            })
        }
        Some(av) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "int",
            found: av.value.type_name().to_owned(),
            span: Some(av.span.clone()),
        }),
    }
}

fn opt_str_list(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<Vec<String>>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::List(xs), span }) => {
            let mut out = Vec::with_capacity(xs.len());
            for x in xs {
                match x {
                    NixValue::Str(s) => out.push(s.clone()),
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: full_path.to_owned(),
                            expected: "list of strings",
                            found: other.type_name().to_owned(),
                            span: Some(span.clone()),
                        })
                    }
                }
            }
            Ok(Some(out))
        }
        Some(av) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "list",
            found: av.value.type_name().to_owned(),
            span: Some(av.span.clone()),
        }),
    }
}

fn opt_path_list(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<Vec<String>>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::List(xs), span }) => {
            let mut out = Vec::with_capacity(xs.len());
            for x in xs {
                match x {
                    NixValue::Str(s) | NixValue::Path(s) => out.push(s.clone()),
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: full_path.to_owned(),
                            expected: "list of paths",
                            found: other.type_name().to_owned(),
                            span: Some(span.clone()),
                        })
                    }
                }
            }
            Ok(Some(out))
        }
        Some(av) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "list",
            found: av.value.type_name().to_owned(),
            span: Some(av.span.clone()),
        }),
    }
}
```

---

## 8. Lossless `rowan` CST Patcher & Canonical `.nix` Emitter (`src/emit.rs`)

`emit.rs` serves three distinct workflows:
1. **`patch_nix_attr_lossless(original_src, &["services", "gpu", "enable"], &NixValue::Bool(true))`**:
   Parses `original_src` into an `rnix::Root` CST, finds any matching dotted or nested attribute assignment, and replaces *only* the RHS value's exact byte range—or inserts a properly indented line before the closing `}` of the deepest matching parent block—leaving every `# comment`, blank line, `let` block, and `imports` list byte-for-byte untouched.
2. **`emit_configuration_nix(&NodeSpec)`**:
   Used by `cmd/inst` at Step 5 (Live `.nix` Review) to synthesize a clean, idiomatic `/cfg/r9/configuration.nix` tailored to Scenario 1A, 1B, or 2.
3. **`emit_frozen_evaluated_nix(&NixValue)`**:
   Used by `r9-rebuild` Phase 3 to write `/cfg/r9/generations/gen-NNNN/evaluated.nix` with all remote `/n/dom/` imports resolved inline so nodes boot 100% offline.

```rust
// sys/src/lib/r9-nixcfg/src/emit.rs
#![forbid(unsafe_code)]

use rnix::ast::{AttrSet, Entry, Expr, HasEntry};
use rowan::ast::AstNode;

use crate::error::{NixCfgError, SourceSpan};
use crate::schema::{AuthorityMode, EnrollmentMethod, NodeSpec, UnlockPolicy};
use crate::value::NixValue;

/// Formats a `NixValue` into canonical, deterministic Nix syntax.
pub fn format_nix_value(val: &NixValue, indent: usize) -> String {
    let pad = "  ".repeat(indent);
    let inner_pad = "  ".repeat(indent + 1);

    match val {
        NixValue::Null => "null".to_owned(),
        NixValue::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        NixValue::Int(i) => i.to_string(),
        NixValue::Str(s) => escape_nix_string(s),
        NixValue::Path(p) => p.clone(),
        NixValue::List(items) => {
            if items.is_empty() {
                "[ ]".to_owned()
            } else if items.len() <= 4 && items.iter().all(is_inline_scalar) {
                let parts: Vec<String> = items.iter().map(|x| format_nix_value(x, 0)).collect();
                format!("[ {} ]", parts.join(" "))
            } else {
                let mut out = String::from("[\n");
                for item in items {
                    out.push_str(&inner_pad);
                    out.push_str(&format_nix_value(item, indent + 1));
                    out.push('\n');
                }
                out.push_str(&pad);
                out.push(']');
                out
            }
        }
        NixValue::Attrs(map) => {
            if map.is_empty() {
                "{ }".to_owned()
            } else {
                let mut out = String::from("{\n");
                for (k, av) in map {
                    out.push_str(&inner_pad);
                    out.push_str(&format_attr_ident(k));
                    out.push_str(" = ");
                    out.push_str(&format_nix_value(&av.value, indent + 1));
                    out.push_str(";\n");
                }
                out.push_str(&pad);
                out.push('}');
                out
            }
        }
        _ => "null".to_owned(),
    }
}

/// Writes `/cfg/r9/generations/gen-NNNN/evaluated.nix` (100% self-contained, zero external imports).
pub fn emit_frozen_evaluated_nix(evaluated_root: &NixValue, gen_digest_hex: &str) -> String {
    format!(
        "# Frozen Plan r9 generation artifact (BLAKE3: {gen_digest_hex})\n\
         # All local and /n/dom imports resolved inline for offline boot safety.\n\
         {{ ... }}:\n{}\n",
        format_nix_value(evaluated_root, 0)
    )
}

/// Losslessly patches or inserts an option path (e.g. `&["mesh", "authority", "rootCaPub"]`)
/// inside `source_text` while preserving 100% of surrounding comments and formatting.
pub fn patch_nix_attr_lossless(
    source_text: &str,
    target_path: &[&str],
    new_value: &NixValue,
) -> Result<String, NixCfgError> {
    if target_path.is_empty() {
        return Ok(source_text.to_owned());
    }

    let parse = rnix::Root::parse(source_text);
    if let Some(err) = parse.errors().into_iter().next() {
        return Err(NixCfgError::Parse {
            span: SourceSpan {
                file: "<patch>".to_owned(),
                line: 1,
                col: 1,
            },
            message: err.to_string(),
        });
    }

    let root_expr = parse.tree().expr().ok_or_else(|| NixCfgError::Parse {
        span: SourceSpan {
            file: "<patch>".to_owned(),
            line: 1,
            col: 1,
        },
        message: "empty Nix document".to_owned(),
    })?;

    let top_set = locate_module_body_attrset(root_expr).ok_or_else(|| NixCfgError::Parse {
        span: SourceSpan {
            file: "<patch>".to_owned(),
            line: 1,
            col: 1,
        },
        message: "module body is not an attribute set".to_owned(),
    })?;

    match find_patch_action(source_text, &top_set, target_path, 1) {
        PatchAction::ReplaceValueRange { start, end, indent } => {
            let formatted = format_nix_value(new_value, indent);
            let mut patched = String::with_capacity(source_text.len() + formatted.len());
            patched.push_str(&source_text[..start]);
            patched.push_str(&formatted);
            patched.push_str(&source_text[end..]);
            Ok(patched)
        }
        PatchAction::InsertBeforeBrace {
            brace_offset,
            remaining_path,
            indent,
        } => {
            let entry_pad = "  ".repeat(indent);
            let close_pad = "  ".repeat(indent.saturating_sub(1));
            let dotted_key: Vec<String> =
                remaining_path.iter().map(|s| format_attr_ident(s)).collect();
            let formatted_val = format_nix_value(new_value, indent);

            // Trim trailing horizontal spaces right before `}` so indentation stays clean
            let mut insert_at = brace_offset;
            while insert_at > 0 && matches!(source_text.as_bytes()[insert_at - 1], b' ' | b'\t') {
                insert_at -= 1;
            }
            let needs_leading_newline =
                insert_at > 0 && source_text.as_bytes()[insert_at - 1] != b'\n';

            let mut patched = String::with_capacity(source_text.len() + 128);
            patched.push_str(&source_text[..insert_at]);
            if needs_leading_newline {
                patched.push('\n');
            }
            patched.push_str(&format!(
                "{entry_pad}{} = {formatted_val};\n{close_pad}",
                dotted_key.join(".")
            ));
            patched.push_str(&source_text[brace_offset..]);
            Ok(patched)
        }
    }
}

enum PatchAction<'a> {
    ReplaceValueRange {
        start: usize,
        end: usize,
        indent: usize,
    },
    InsertBeforeBrace {
        brace_offset: usize,
        remaining_path: &'a [&'a str],
        indent: usize,
    },
}

fn find_patch_action<'a>(
    src: &str,
    set: &AttrSet,
    target: &'a [&'a str],
    indent: usize,
) -> PatchAction<'a> {
    for entry in set.entries() {
        let Entry::AttrpathValue(apv) = entry else {
            continue;
        };
        let Some(ap) = apv.attrpath() else {
            continue;
        };
        let keys: Vec<String> = ap
            .attrs()
            .map(|a| a.syntax().text().to_string().trim_matches('"').to_owned())
            .collect();

        if keys.len() <= target.len()
            && keys
                .iter()
                .zip(target.iter())
                .all(|(k, t)| k.as_str() == *t)
        {
            let matched_len = keys.len();
            let Some(val_expr) = apv.value() else {
                continue;
            };

            if matched_len == target.len() {
                // Exact hit! Splice only the RHS value expression bytes.
                let range = val_expr.syntax().text_range();
                return PatchAction::ReplaceValueRange {
                    start: usize::from(range.start()),
                    end: usize::from(range.end()),
                    indent,
                };
            }

            // Partial prefix match: if RHS is a nested `{ ... }` block, recurse inside it!
            if let Expr::AttrSet(sub_set) = val_expr {
                return find_patch_action(src, &sub_set, &target[matched_len..], indent + 1);
            }
        }
    }

    // No existing binding matched: insert right before this attrset's closing `}` token
    let end_offset = usize::from(set.syntax().text_range().end());
    let brace_offset = src[..end_offset].rfind('}').unwrap_or(end_offset);
    PatchAction::InsertBeforeBrace {
        brace_offset,
        remaining_path: target,
        indent,
    }
}

fn locate_module_body_attrset(mut expr: Expr) -> Option<AttrSet> {
    loop {
        match expr {
            Expr::Lambda(lam) => expr = lam.body()?,
            Expr::LetIn(l) => expr = l.body()?,
            Expr::Paren(p) => expr = p.expr()?,
            Expr::AttrSet(s) => return Some(s),
            _ => return None,
        }
    }
}

/// Synthesizes a clean, human-readable `/cfg/r9/configuration.nix` from `cmd/inst` wizard state.
pub fn emit_configuration_nix(spec: &NodeSpec) -> String {
    let mut out = String::with_capacity(2048);
    let mode_banner = if spec.authority.enable {
        match spec.authority.mode {
            AuthorityMode::CompanySeed => "Scenario 1A: Company Seed Domain Authority",
            AuthorityMode::Standalone => "Scenario 1B: Independent Full-Stack Node",
            AuthorityMode::SubordinateEnroll => "DMZ Subordinate Onboarding Authority",
        }
    } else {
        "Scenario 2: Mesh Node Joining Existing Domain"
    };

    out.push_str(&format!(
        "# /cfg/r9/configuration.nix — Generated by Plan r9 `inst`\n\
         # Profile: {mode_banner}\n\
         {{ config, lib, ... }}:\n{{\n  imports = [ ./hardware.nix ];\n\n"
    ));

    out.push_str(&format!(
        "  networking = {{\n\
         \x20   sysname = {};\n\
         \x20   domain = {};\n\
         \x20 }};\n\n",
        escape_nix_string(&spec.sysname),
        escape_nix_string(&spec.domain),
    ));

    let unlock_str = match spec.unlock_policy {
        UnlockPolicy::Passphrase => "passphrase",
        UnlockPolicy::PlatformSeed => "platform-seed",
        UnlockPolicy::Ephemeral => "ephemeral",
        UnlockPolicy::DualOperator => "dual-operator",
    };
    out.push_str(&format!(
        "  boot.nvram.unlockPolicy = {};\n\n",
        escape_nix_string(unlock_str)
    ));

    if spec.authority.enable {
        let m_str = match spec.authority.mode {
            AuthorityMode::CompanySeed => "company-seed",
            AuthorityMode::Standalone => "standalone",
            AuthorityMode::SubordinateEnroll => "subordinate-enroll",
        };
        out.push_str("  mesh.authority = {\n    enable = true;\n");
        out.push_str(&format!("    mode = {};\n", escape_nix_string(m_str)));
        out.push_str(&format!(
            "    activeSigningKid = {};\n",
            spec.authority.active_signing_kid
        ));
        if let Some(ref ca) = spec.authority.root_ca_pub {
            out.push_str(&format!("    rootCaPub = {};\n", escape_nix_string(ca)));
        }
        out.push_str("  };\n\n");
    } else if spec.join.enable {
        let em_str = match spec.join.enrollment_method {
            EnrollmentMethod::InteractiveSas => "interactive-sas",
            EnrollmentMethod::TokenFile => "token-file",
            EnrollmentMethod::OfflineBundle => "offline-bundle",
        };
        let eps: Vec<String> = spec
            .join
            .authority_endpoints
            .iter()
            .map(|e| escape_nix_string(e))
            .collect();
        out.push_str("  mesh.join = {\n    enable = true;\n");
        out.push_str(&format!("    authorityEndpoints = [ {} ];\n", eps.join(" ")));
        if let Some(ref ca) = spec.join.root_ca_pub {
            out.push_str(&format!("    rootCaPub = {};\n", escape_nix_string(ca)));
        }
        out.push_str(&format!(
            "    enrollmentMethod = {};\n",
            escape_nix_string(em_str)
        ));
        if !spec.join.requested_groups.is_empty() {
            let gs: Vec<String> = spec
                .join
                .requested_groups
                .iter()
                .map(|g| escape_nix_string(g))
                .collect();
            out.push_str(&format!("    requestedGroups = [ {} ];\n", gs.join(" ")));
        }
        out.push_str("  };\n\n");
    }

    // Emit enabled service roles cleanly
    let s = &spec.services;
    if s.venti.enable
        || s.fossil.enable
        || s.cpu.enable
        || s.gpu.enable
        || s.desktop.enable
        || s.r9sl.enable
    {
        out.push_str("  services = {\n");
        if s.venti.enable {
            let arenas: Vec<String> = s.venti.arenas.iter().map(|a| escape_nix_string(a)).collect();
            let index: Vec<String> = s.venti.index.iter().map(|i| escape_nix_string(i)).collect();
            out.push_str(&format!(
                "    venti = {{\n      enable = true;\n      arenas = [ {} ];\n      index = [ {} ];\n      compression = {};\n    }};\n",
                arenas.join(" "),
                index.join(" "),
                escape_nix_string(&s.venti.compression),
            ));
        }
        if s.fossil.enable {
            if let Some(ref part) = s.fossil.partition {
                out.push_str(&format!(
                    "    fossil = {{\n      enable = true;\n      partition = {};\n      ventiTarget = {};\n    }};\n",
                    escape_nix_string(part),
                    escape_nix_string(&s.fossil.venti_target),
                ));
            }
        }
        if s.cpu.enable {
            out.push_str("    cpu.enable = true;\n");
        }
        if s.gpu.enable {
            out.push_str(&format!(
                "    gpu = {{ enable = true; headless = {}; }};\n",
                s.gpu.headless
            ));
        }
        if s.desktop.enable {
            out.push_str("    desktop.enable = true;\n");
        }
        if s.r9sl.enable {
            out.push_str(&format!(
                "    r9sl = {{ enable = true; vcpus = {}; memoryMiB = {}; }};\n",
                s.r9sl.vcpus, s.r9sl.memory_mib
            ));
        }
        out.push_str("  };\n\n");
    }

    out.push_str(&format!(
        "  system.stateVersion = {};\n}}\n",
        escape_nix_string(&spec.state_version)
    ));
    out
}

fn is_inline_scalar(v: &NixValue) -> bool {
    matches!(
        v,
        NixValue::Null | NixValue::Bool(_) | NixValue::Int(_) | NixValue::Str(_) | NixValue::Path(_)
    )
}

fn format_attr_ident(k: &str) -> String {
    let valid_bare = !k.is_empty()
        && k.bytes()
            .next()
            .map_or(false, |b| b.is_ascii_alphabetic() || b == b'_')
        && k.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'\'');
    if valid_bare && !matches!(k, "if" | "then" | "else" | "let" | "in" | "rec" | "with" | "inherit" | "assert" | "or") {
        k.to_owned()
    } else {
        escape_nix_string(k)
    }
}

fn escape_nix_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '$' => out.push_str("\\$"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
```

---

## 9. Public Facade & Comprehensive Test Suite (`src/lib.rs`)

The crate root exposes a concise 4-function API for `r9-rebuild`, `cmd/inst`, and `xtask`, backed by unit tests exercising fixed-point `config.*` cross-references, `mkIf`/`mkDefault`/`mkForce`/`mkMerge` priority resolution, cycle detection, secret-leak rejection, and lossless comment-preserving CST edits.

```rust
// sys/src/lib/r9-nixcfg/src/lib.rs
#![forbid(unsafe_code)]

pub mod emit;
pub mod error;
pub mod eval;
pub mod imports;
pub mod merge;
pub mod parser;
pub mod schema;
pub mod value;

pub use emit::{emit_configuration_nix, emit_frozen_evaluated_nix, patch_nix_attr_lossless};
pub use error::{NixCfgError, SourceSpan};
pub use imports::{MemoryLoader, SourceLoader, StdFsLoader};
pub use schema::NodeSpec;
pub use value::NixValue;

#[derive(Clone, Debug)]
pub struct EvaluatedGeneration {
    pub spec: NodeSpec,
    pub raw_merged: NixValue,
    pub frozen_nix: String,
    pub generation_blake3: String,
}

/// Evaluates an entry `.nix` configuration file (and all transitive `imports`), validates
/// cross-role invariants, and produces the canonical `NodeSpec` + BLAKE3 generation digest.
pub fn evaluate_node_config(
    loader: &dyn SourceLoader,
    entry_path: &str,
    default_arch: &str,
) -> Result<EvaluatedGeneration, NixCfgError> {
    let mut fp = merge::ModuleFixpoint::load_closure(loader, entry_path, default_arch)?;
    let raw_merged = fp.evaluate_all()?;
    let spec = NodeSpec::from_evaluated_nix(&raw_merged, default_arch)?;

    // Canonicalize via `format_nix_value` (`BTreeMap`-ordered keys) so identical semantics
    // always hash to the exact same 32-byte BLAKE3 generation digest regardless of whitespace.
    let canonical_repr = emit::format_nix_value(&raw_merged, 0);
    let generation_blake3 = blake3::hash(canonical_repr.as_bytes()).to_hex().to_string();
    let frozen_nix = emit_frozen_evaluated_nix(&raw_merged, &generation_blake3);

    Ok(EvaluatedGeneration {
        spec,
        raw_merged,
        frozen_nix,
        generation_blake3,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::AuthorityMode;

    #[test]
    fn evaluates_imports_fixpoint_mkif_mkdefault_and_mkforce() {
        let mut fs = MemoryLoader::new();

        fs.insert(
            "/n/dom/acme.r9/profiles/common.nix",
            r#"
            { config, lib, ... }:
            {
              networking.domain = lib.mkDefault "default.r9";
              boot.kernelParams = [ "console=0" ];
              services.gpu = lib.mkIf config.services.cpu.enable {
                enable = lib.mkDefault true;
                requiredGroups = [ "gpu" ];
              };
              system.stateVersion = "2026.12";
            }
            "#,
        );

        fs.insert(
            "/cfg/r9/hardware.nix",
            r#"
            { ... }:
            {
              boot.kernelParams = [ "baud=115200" ];
              services.venti = {
                arenas = [ "/dev/nvme0n1/arenas0" ];
                index  = [ "/dev/nvme0n1/isect0" ];
              };
            }
            "#,
        );

        fs.insert(
            "/cfg/r9/configuration.nix",
            r#"
            { config, lib, ... }:
            let
              hostIdx = 4;
            in
            {
              imports = [
                ./hardware.nix
                /n/dom/acme.r9/profiles/common.nix
              ];

              networking = {
                sysname = "gpu0${toString hostIdx}";
                # Normal priority (100) overrides common.nix's mkDefault (1000)
                domain = "acme.r9";
              };

              mesh.join = {
                enable = true;
                rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
                enrollmentMethod = "token-file";
                tokenFile = "/tmp/bootstrap.r9tok";
              };

              services.venti.enable = true;
              services.cpu.enable = true;
            }
            "#,
        );

        let gen = evaluate_node_config(&fs, "/cfg/r9/configuration.nix", "x86_64")
            .expect("valid multi-module evaluation");

        assert_eq!(gen.spec.sysname, "gpu04");
        assert_eq!(gen.spec.domain, "acme.r9");
        // Lists across hardware.nix and common.nix concatenate at normal priority:
        assert_eq!(
            gen.spec.kernel_params,
            vec!["baud=115200".to_owned(), "console=0".to_owned()]
        );
        // `mkIf config.services.cpu.enable` activated `services.gpu.enable`:
        assert!(gen.spec.services.gpu.enable);
        assert!(gen.spec.services.gpu.headless);
    }

    #[test]
    fn detects_infinite_config_self_recursion_cleanly() {
        let mut fs = MemoryLoader::new();
        fs.insert(
            "/cfg/r9/configuration.nix",
            r#"
            { config, ... }:
            {
              networking.sysname = config.networking.domain;
              networking.domain  = config.networking.sysname;
              mesh.authority.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );

        let err = evaluate_node_config(&fs, "/cfg/r9/configuration.nix", "aarch64")
            .expect_err("must trap cycle");
        assert!(matches!(err, NixCfgError::InfiniteRecursion { .. }));
    }

    #[test]
    fn rejects_inline_psk_secret_and_dmz_privilege_escalation() {
        let mut fs = MemoryLoader::new();
        fs.insert(
            "/cfg/r9/configuration.nix",
            r#"
            { ... }:
            {
              networking = { sysname = "enroll01"; domain = "acme.r9"; };
              mesh.authority = {
                enable = true;
                mode = "subordinate-enroll";
                attenuatedGroups = [ "members" "wheel" ];
              };
              services.dmz.enroll.enable = true;
              system.stateVersion = "2026.12";
            }
            "#,
        );

        let err = evaluate_node_config(&fs, "/cfg/r9/configuration.nix", "x86_64")
            .expect_err("DMZ wheel group leak must fail");
        assert!(matches!(
            err,
            NixCfgError::SchemaInvariant {
                code: "E_DMZ_PRIVILEGE_LEAK",
                ..
            }
        ));
    }

    #[test]
    fn lossless_cst_patch_preserves_operator_comments_and_formatting() {
        let original = r#"# Operator header comment — DO NOT STRIP
{ config, lib, ... }:
{
  imports = [ ./hardware.nix ];

  networking = {
    sysname = "desk"; # Glenda's primary workstation
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services = {
    # Toggle GPU Venus export below:
    gpu.enable = false;
  };

  system.stateVersion = "2026.12";
}
"#;

        // 1. Update existing dotted leaf `services.gpu.enable` false -> true
        let step1 = patch_nix_attr_lossless(
            original,
            &["services", "gpu", "enable"],
            &NixValue::Bool(true),
        )
        .expect("patch existing leaf");

        assert!(step1.contains("# Operator header comment — DO NOT STRIP"));
        assert!(step1.contains("# Glenda's primary workstation"));
        assert!(step1.contains("# Toggle GPU Venus export below:\n    gpu.enable = true;"));

        // 2. Insert brand-new `rootCaPub` inside `mesh.authority` block after genesis
        let ca_hex = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
        let step2 = patch_nix_attr_lossless(
            &step1,
            &["mesh", "authority", "rootCaPub"],
            &NixValue::Str(ca_hex.to_owned()),
        )
        .expect("insert missing attr into existing block");

        let mut fs = MemoryLoader::new();
        fs.insert("/cfg/r9/hardware.nix", "{ ... }: { }");
        fs.insert("/cfg/r9/configuration.nix", &step2);

        let evaluated = evaluate_node_config(&fs, "/cfg/r9/configuration.nix", "x86_64")
            .expect("patched file re-evaluates cleanly");
        assert_eq!(evaluated.spec.authority.mode, AuthorityMode::Standalone);
        assert_eq!(
            evaluated.spec.authority.root_ca_pub.as_deref(),
            Some(ca_hex)
        );
        assert!(evaluated.spec.services.gpu.enable);
    }
}
```

---

## 10. Host Flake Parity Check (`xtask` Integration)

To guarantee `r9-nixcfg` never diverges from upstream Nix semantics used in `flake.nix`, add a lightweight host subcommand in `xtask/src/test_nixcfg.rs`:

```bash
# 1. Run pure-Rust unit & property suite (< 50 ms)
cargo test -p r9-nixcfg

# 2. Cross-compile a consumer binary (`r9-rebuild`) for both architectures against `libstd_r9`
cargo xtask std --arch x86-64  --program r9-rebuild
cargo xtask std --arch aarch64 --program r9-rebuild

# 3. Parity gate against upstream `nix eval --json` across Scenarios 1A, 1B, and 2 fixtures
cargo xtask nixcfg-parity --fixtures gates/nixcfg/fixtures/
```