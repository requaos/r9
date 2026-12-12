//! `rc`'s core — Plan 9's shell (rc(1); Harvey's `sys/src/cmd/rc/` is
//! the C it replaces), in the pure-core shape D-04 asks for: a
//! hand-written lexer and parser over an AST, and an interpreter whose
//! process and file services come through a `Sys` trait.  Nothing here
//! reads the process's own arguments, descriptors or environment; the
//! thin shell in `src/main.rs` (11-10) gives the core those, and the
//! host's tests give it in-memory ones.
//!
//! The donor, module by module, so a rule found in the Rust can be read
//! beside the C it came from:
//!
//! | this crate | the donor |
//! |---|---|
//! | [`lex`](crate::lex) | `lex.c` — the one-byte reader through `rutf`, quoting, free carets, glob marks, redirection decorations, comments |
//! | `parse` (11-08) | `syn.y` — the grammar, as a recursive-descent parser |
//! | `ast` (11-08) | `rc.h`'s `tree`, without the parse-stack scaffolding |
//! | `word` and `glob` (11-09) | `exec.c`'s expansion (`Xs`, `Xdol`, `Xcount`, `Xsub`, `Xconc`) and `glob.c` |
//! | `here` (11-09) | `here.c` — `<<` bodies read at compile time |
//! | `interp` (11-10) | `exec.c`, `havefork.c` and `simple.c` — the control flow and the process shapes |
//! | `builtins`, `env`, `trap`, `startup` (11-11) | `plan9.c`, `simple.c`, `trap.c` and `var.c` |
//! | `sys` (11-10) | the trait that replaces the donor's `unix.c`/`plan9.c` halves |
//!
//! The token model in [`token`](crate::token) is `syn.y`'s terminal set;
//! the lexer emits them one at a time, as `lex.c`'s `yylex` does,
//! including the free caret the parser never sees written.

// The core is safe code; the shell's process wiring is the thin half.
#![forbid(unsafe_code)]

pub mod ast;
pub mod builtins;
pub mod env;
pub mod glob;
pub mod here;
pub mod interp;
pub mod lex;
pub mod parse;
pub mod startup;
pub mod sys;
pub mod token;
pub mod trap;
pub mod word;

#[cfg(test)]
pub(crate) mod harness;
