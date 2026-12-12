//! The raw `/env` store: `plan9.c`'s `Vinit` and `addenv`, the one
//! writable store the interpreter holds (`11-09`'s [`Vars`]).
//!
//! The std's own environment is deliberately not used: `sys/env/r9.rs`
//! turns an embedded NUL into a space (`Pitfall 3`), which would flatten
//! `path=(. /bin)` into one word.  Every entry here is a file under
//! `/env`, read and written through [`Sys`]'s `env_*` methods, with the
//! donor's byte shapes: a variable is its words each followed by a NUL;
//! a function is `fn <quoted name> <source>\n` under `fn#<name>`.

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::Ast;
use crate::sys::Sys;
use crate::word::{Env, Vars};

/// The variables and functions of `/env`, with the donor's change
/// bookkeeping (`var.changed` and `var.fnchanged`).
#[derive(Default)]
pub struct EnvStore {
    vars: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
    fns: BTreeMap<Vec<u8>, Ast>,
    changed_vars: BTreeSet<Vec<u8>>,
    changed_fns: BTreeSet<Vec<u8>>,
}

impl EnvStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// `Vinit` (`plan9.c:128-180`): read every `/env` entry as files, a
    /// NUL-separated word list each, skipping `fn#` entries and empty
    /// files; every loaded entry starts unchanged.
    pub fn vinit<S: Sys>(&mut self, sys: &mut S) -> std::io::Result<()> {
        let _ = sys;
        unimplemented!("11-11 environment")
    }
}

/// `Updenv` (`plan9.c:280-325`): write every changed variable and
/// function to `/env`, and remove the files of variables that went.
pub fn updenv<S: Sys>(sys: &mut S, store: &mut EnvStore) {
    let _ = (sys, store);
    unimplemented!("11-11 environment")
}

impl Env for EnvStore {
    fn get(&self, name: &[u8]) -> Vec<Vec<u8>> {
        let _ = name;
        unimplemented!("11-11 environment")
    }

    fn get_n(&self, n: usize) -> Vec<Vec<u8>> {
        let _ = n;
        unimplemented!("11-11 environment")
    }

    fn count(&self) -> usize {
        unimplemented!("11-11 environment")
    }
}

impl Vars for EnvStore {
    fn set(&mut self, name: &[u8], words: Vec<Vec<u8>>) {
        let _ = (name, words);
        unimplemented!("11-11 environment")
    }

    fn set_n(&mut self, n: usize, words: Vec<Vec<u8>>) {
        let _ = (n, words);
        unimplemented!("11-11 environment")
    }

    fn unset(&mut self, name: &[u8]) {
        let _ = name;
        unimplemented!("11-11 environment")
    }

    fn function(&self, name: &[u8]) -> Option<&Ast> {
        let _ = name;
        unimplemented!("11-11 environment")
    }

    fn define_function(&mut self, name: &[u8], body: Option<Ast>) {
        let _ = (name, body);
        unimplemented!("11-11 environment")
    }
}

#[cfg(test)]
mod tests;
