//! The raw `/env` store: `plan9.c`'s `Vinit` and `addenv`, the one
//! writable store the interpreter holds ([`Vars`]).
//!
//! The std's own environment is deliberately not used: `sys/env/r9.rs`
//! turns an embedded NUL into a space, which would flatten
//! `path=(. /bin)` into one word.  Every entry here is a file under
//! `/env`, read and written through [`Sys`]'s `env_*` methods, with the
//! donor's byte shapes: a variable is its words each followed by a NUL;
//! a function is `fn <quoted name> <source>\n` under `fn#<name>`.

use std::collections::{BTreeMap, BTreeSet};

use r9_cmdlib::quote_rc_bytes;

use crate::ast::{self, Ast};
use crate::sys::Sys;
use crate::word::{Env, Vars};

/// The variables and functions of `/env`, with the donor's change
/// bookkeeping (`var.changed` and `var.fnchanged`).
#[derive(Default)]
pub struct EnvStore {
    vars: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
    fns: BTreeMap<Vec<u8>, Ast>,
    changed_vars: BTreeSet<Vec<u8>>,
    removed_vars: BTreeSet<Vec<u8>>,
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
        for (name, value) in sys.env_list()? {
            if name.starts_with(b"fn#") || value.is_empty() {
                continue;
            }
            let words = split_nul(&value);
            self.vars.insert(name, words);
        }
        self.changed_vars.clear();
        self.changed_fns.clear();
        self.removed_vars.clear();
        Ok(())
    }

    /// The donor's `addenv`: write every changed entry and remove the
    /// files of variables that went, then clear the bookkeeping.
    fn addenv<S: Sys>(&mut self, sys: &mut S) {
        let removed: Vec<Vec<u8>> = self.removed_vars.iter().cloned().collect();
        for name in removed {
            if env_name_ok(&name) {
                let _ = sys.env_remove(&name);
            }
        }
        self.removed_vars.clear();

        let changed: Vec<Vec<u8>> = self.changed_vars.iter().cloned().collect();
        for name in changed {
            if !env_name_ok(&name) {
                continue;
            }
            let value = match self.vars.get(&name) {
                Some(words) => {
                    let mut bytes = Vec::new();
                    for word in words {
                        bytes.extend_from_slice(word);
                        bytes.push(0);
                    }
                    bytes
                }
                None => Vec::new(),
            };
            let _ = sys.env_set(&name, &value);
        }
        self.changed_vars.clear();

        let changed: Vec<Vec<u8>> = self.changed_fns.iter().cloned().collect();
        for name in changed {
            if !env_name_ok(&name) {
                continue;
            }
            let mut entry = b"fn#".to_vec();
            entry.extend_from_slice(&name);
            let value = match self.fns.get(&name) {
                Some(body) => {
                    let mut text = b"fn ".to_vec();
                    text.extend_from_slice(&quote_rc_bytes(&name));
                    text.push(b' ');
                    text.extend_from_slice(&ast::print(body));
                    text.push(b'\n');
                    text
                }
                None => Vec::new(),
            };
            let _ = sys.env_set(&entry, &value);
        }
        self.changed_fns.clear();
    }
}

/// A variable's value bytes: its words each followed by a NUL (`addenv`,
/// `plan9.c:293-298`).
pub fn value_bytes(words: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in words {
        bytes.extend_from_slice(word);
        bytes.push(0);
    }
    bytes
}

/// `Vinit`'s split (`plan9.c:157-172`): words on NUL, the terminator of
/// the last word dropped — an interior empty word survives.
pub fn split_nul(value: &[u8]) -> Vec<Vec<u8>> {
    let mut words: Vec<Vec<u8>> = value.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect();
    if words.last().is_some_and(|word| word.is_empty()) {
        words.pop();
    }
    words
}

/// A name that is safe as one `/env` file: no NUL, no separator.
fn env_name_ok(name: &[u8]) -> bool {
    !name.is_empty() && !name.iter().any(|byte| *byte == 0 || *byte == b'/')
}

/// `Updenv` (`plan9.c:280-325`): write every changed variable and
/// function to `/env`, and remove the files of variables that went.
pub fn updenv<S: Sys>(sys: &mut S, store: &mut EnvStore) {
    store.addenv(sys);
}

impl Env for EnvStore {
    fn get(&self, name: &[u8]) -> Vec<Vec<u8>> {
        self.vars.get(name).cloned().unwrap_or_default()
    }

    fn get_n(&self, n: usize) -> Vec<Vec<u8>> {
        if n == 0 {
            return self.get(b"*");
        }
        self.get(b"*").get(n - 1).cloned().into_iter().collect()
    }

    fn count(&self) -> usize {
        self.get(b"*").len()
    }

    fn names(&self) -> Vec<Vec<u8>> {
        self.vars.keys().cloned().collect()
    }
}

impl Vars for EnvStore {
    fn set(&mut self, name: &[u8], words: Vec<Vec<u8>>) {
        self.vars.insert(name.to_vec(), words);
        self.removed_vars.remove(name);
        self.changed_vars.insert(name.to_vec());
    }

    fn set_n(&mut self, n: usize, words: Vec<Vec<u8>>) {
        let mut star = self.get(b"*");
        if n == 0 {
            star = words;
        } else {
            while star.len() < n {
                star.push(Vec::new());
            }
            star[n - 1] = words.into_iter().next().unwrap_or_default();
        }
        self.set(b"*", star);
    }

    fn unset(&mut self, name: &[u8]) {
        self.vars.remove(name);
        self.changed_vars.remove(name);
        self.removed_vars.insert(name.to_vec());
    }

    fn function(&self, name: &[u8]) -> Option<&Ast> {
        self.fns.get(name)
    }

    fn define_function(&mut self, name: &[u8], body: Option<Ast>) {
        match body {
            Some(body) => {
                self.fns.insert(name.to_vec(), body);
            }
            None => {
                self.fns.remove(name);
            }
        }
        self.changed_fns.insert(name.to_vec());
    }

    fn function_names(&self) -> Vec<Vec<u8>> {
        self.fns.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests;
