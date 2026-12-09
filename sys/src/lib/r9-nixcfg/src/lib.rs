//! `r9-nixcfg` — a total, terminating, side-effect-free evaluator for the
//! documented Plan r9 Nix module subset.
//!
//! The crate is a standalone Cargo workspace, never a member of the kernel
//! workspace.  It depends only on `rnix`, `rowan`, and `blake3`; it performs
//! no network access, no derivations, and no shell execution.

#![forbid(unsafe_code)]

pub mod error;
pub mod eval;
pub mod imports;
pub mod merge;
pub mod parser;
pub mod schema;
pub mod value;

pub use error::{NixCfgError, SourceSpan};
pub use eval::{
    EmptyFixpoint, Env, EvalBudget, FixpointInterface, deep_eq_forced, evaluate_module_root,
    evaluate_standalone, force_deep, force_value,
};
pub use imports::{
    MemoryLoader, SourceLoader, StdFsLoader, normalize_nix_path, resolve_import_path,
};
pub use merge::ModuleFixpoint;
pub use parser::{parse_nix_source, span_of_offset};
pub use value::{
    AnnotatedValue, AttrPath, Combinator, NixCallable, NixValue, ParsedFile, Priority,
    SharedSource, Thunk, ThunkRef, ThunkState,
};
