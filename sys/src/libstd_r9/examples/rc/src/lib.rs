//! `rc`'s core: a hand-written lexer, parser and interpreter for Plan 9's
//! shell. The `Sys` trait supplies process and file services from `main.rs`
//! on r9 and from in-memory implementations in host tests.
//!
//! Correspondence with Harvey's `sys/src/cmd/rc/`:
//!
//! | this crate | the donor |
//! |---|---|
//! | [`lex`](crate::lex) | `lex.c` — the one-byte reader through `rutf`, quoting, free carets, glob marks, redirection decorations, comments |
//! | `parse` | `syn.y` — the grammar, as a recursive-descent parser |
//! | `ast` | `rc.h`'s `tree`, without the parse-stack scaffolding |
//! | `word` and `glob` | `exec.c`'s expansion (`Xs`, `Xdol`, `Xcount`, `Xsub`, `Xconc`) and `glob.c` |
//! | `here` | `here.c` — `<<` bodies read at compile time |
//! | `interp` | `exec.c`, `havefork.c` and `simple.c` — control flow and process creation |
//! | `builtins`, `env`, `trap`, `startup` | `plan9.c`, `simple.c`, `trap.c` and `var.c` |
//! | `sys` | the trait that replaces the donor's `unix.c`/`plan9.c` halves |
//!
//! The token model in [`token`](crate::token) is `syn.y`'s terminal set;
//! the lexer emits them one at a time, as `lex.c`'s `yylex` does,
//! including the free caret the parser never sees written.

// The core is safe code; the shell's process wiring is the thin half.
#![forbid(unsafe_code)]

pub mod ast;
pub mod builtins;
pub mod complete;
pub mod config;
pub mod env;
pub mod glob;
pub mod here;
pub mod highlight;
pub mod history;
pub mod interp;
pub mod lex;
pub mod line_edit;
pub mod parse;
pub mod prompt;
pub mod startup;
pub mod sys;
pub mod token;
pub mod trap;
pub mod word;

#[cfg(test)]
pub(crate) mod harness;
