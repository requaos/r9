//! `exec.c`'s word expansion: the donor's list algebra (`Xs`, `Xdol`,
//! `Xqdol`, `Xcount`, `Xsub`, `Xconc`; `exec.c:602-840`) and the splitter
//! `havefork.c:78-152` uses.
//!
//! A word is a list of byte words, never a string.  The store expansion
//! reads is [`Env`], the read-only view; the one writable store is
//! [`Vars`], which the interpreter holds (11-10) and `env.rs` implements
//! over raw `/env` files (11-11).  Expansion never reads anything else —
//! no process environment, no globals.
//!
//! The donor's substeps, cited where they matter:
//!
//! - `$name` is the variable's list (`Xdol`, `exec.c:674-700`); an absent
//!   variable is the empty list.  A name that is digits with a non-zero
//!   value is `$*(n)`: the nth `$*` word, or nothing when out of range.
//! - `$#name` is a one-word count (`Xcount`, `exec.c:810-840`); a numeric
//!   name is 1/0 for whether `$*(n)` exists.
//! - `$"name` is one word, the list joined by single spaces
//!   (`Xqdol`, `exec.c:702-740`); zero components give one empty word.
//! - `$name(m-n …)` takes one-based ranges, each range inclusive, `m-` to
//!   the end, out-of-range ranges dropped (`subwords`, `exec.c:759-789`;
//!   `Xsub`, `exec.c:791-808`).  A range word the parser could not fold is
//!   expanded here first, then read as digits as the donor reads them.
//! - `^` pairs equal-length lists, distributes a single element, refuses a
//!   one-sided empty list with `null list in concatenation`, and unequal
//!   lengths above one with `mismatched list lengths in concatenation`
//!   (`conclist`, `exec.c:603-617`; `Xconc`, `exec.c:619-640`).
//! - a backquote's output is split on the runes of `$ifs` (no default in
//!   the code: `rcmain` sets it), or on `split{...}`'s literal set
//!   (`Xbackq`, `havefork.c:78-152`).  Separator runs never make empty
//!   words; an empty separator set makes the whole output one word, which
//!   is what both Harvey's and plan9port's loop do (`utfutf("", utf)` is
//!   nil, so every rune is appended).
//!
//! Errors carry the donor's `Xerror1` message through [`io::Error`]; an
//! interpreter sets `$status` from it (11-10).

use std::io;

use crate::ast::{Ast, SubscriptRange, WordExpr, deglob};

/// The read-only view expansion sees (`vlook`, `count`; `var.c`).
///
/// Implemented by the interpreter's store (11-10) and by `env.rs` over
/// the raw `/env` files (11-11); the host pins use a map.
pub trait Env {
    /// The variable's words; an absent variable is an empty list.
    fn get(&self, name: &[u8]) -> Vec<Vec<u8>>;

    /// The nth `$*` word as a zero-or-one-word list.  `n == 0` is the
    /// whole `$*` list, the writable store's counterpart of [`set_n`].
    ///
    /// [`set_n`]: Vars::set_n
    fn get_n(&self, n: usize) -> Vec<Vec<u8>>;

    /// The number of `$*` words (`count(vlook("*")->val)`).
    fn count(&self) -> usize;
}

/// The one writable store: variables and functions (`var.c`'s `var`).
///
/// The interpreter holds a `Vars` (11-10); `env.rs` implements both
/// traits over `/env` (11-11).  Expansion itself only needs [`Env`].
pub trait Vars: Env {
    /// Set a variable's words (`Xassign`, `exec.c:642-672`).
    fn set(&mut self, name: &[u8], words: Vec<Vec<u8>>);

    /// Set `$*`: `n == 0` replaces the whole list, `n >= 1` replaces the
    /// nth word (growing the list with empty words when needed), the
    /// donor's positional update (`Xdol`'s lookups; `shift`).
    fn set_n(&mut self, n: usize, words: Vec<Vec<u8>>);

    /// Remove a variable (`Xdelfn`'s variable half).
    fn unset(&mut self, name: &[u8]);

    /// A function body, when defined (`Xfn`, `code.c:181-195`).
    fn function(&self, name: &[u8]) -> Option<&Ast>;

    /// Define (`Some`) or remove (`None`) a function (`Xdelfn`).
    fn define_function(&mut self, name: &[u8], body: Option<Ast>);
}

/// A backquote's command runner: the interpreter's fork-and-read
/// (`Xbackq`, `havefork.c:78-152`) behind a trait, so the word expander
/// stays pure.  The host pins use a mock that answers a fixed list.
pub trait Backquote {
    /// Run `body`, split its output on `split` when written or on the
    /// interpreter's `$ifs` when not.
    fn run(&mut self, body: &Ast, split: Option<&[u8]>) -> io::Result<Vec<Vec<u8>>>;
}

/// `Xs`/`Xdol`/…: one word's list (`exec.c:602-840`).
///
/// Every [`WordExpr`] form is here.  `PipeFd` is the one the interpreter
/// must run before expansion (`Xpipefd`, `havefork.c:154-239`); this
/// function refuses it rather than inventing a descriptor.
pub fn expand(
    expr: &WordExpr,
    env: &dyn Env,
    backquote: &mut dyn Backquote,
) -> io::Result<Vec<Vec<u8>>> {
    let _ = (expr, env, backquote);
    todo!("11-09 task 1: the donor's list algebra")
}

/// Split backquote output on each rune of `ifs` (`Xbackq`,
/// `havefork.c:78-152`): one word per run between separators, no empty
/// words for adjacent separators, and an empty set gives one word.
pub fn split(output: &[u8], ifs: &[u8]) -> Vec<Vec<u8>> {
    let _ = (output, ifs);
    todo!("11-09 task 1: the donor's ifs splitter")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;

    use super::*;
    use crate::ast::PipeDir;

    /// The host pins' store: a map with the writable interface, proving
    /// `Env`/`Vars` are one object-safe contract.
    #[derive(Default)]
    struct Store {
        vars: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
        functions: BTreeMap<Vec<u8>, Ast>,
    }

    impl Store {
        fn with(pairs: &[(&[u8], &[&[u8]])]) -> Self {
            let mut store = Self::default();
            for (name, words) in pairs {
                store.set(name, words.iter().map(|word| word.to_vec()).collect());
            }
            store
        }
    }

    impl Env for Store {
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
    }

    impl Vars for Store {
        fn set(&mut self, name: &[u8], words: Vec<Vec<u8>>) {
            self.vars.insert(name.to_vec(), words);
        }

        fn set_n(&mut self, n: usize, words: Vec<Vec<u8>>) {
            if n == 0 {
                self.set(b"*", words);
                return;
            }
            let mut star = self.get(b"*");
            while star.len() < n {
                star.push(Vec::new());
            }
            star[n - 1] = words.into_iter().next().unwrap_or_default();
            self.set(b"*", star);
        }

        fn unset(&mut self, name: &[u8]) {
            self.vars.remove(name);
        }

        fn function(&self, name: &[u8]) -> Option<&Ast> {
            self.functions.get(name)
        }

        fn define_function(&mut self, name: &[u8], body: Option<Ast>) {
            match body {
                Some(body) => {
                    self.functions.insert(name.to_vec(), body);
                }
                None => {
                    self.functions.remove(name);
                }
            }
        }
    }

    #[derive(Default)]
    struct Mock {
        result: Vec<Vec<u8>>,
        calls: Vec<(Ast, Option<Vec<u8>>)>,
    }

    impl Backquote for Mock {
        fn run(&mut self, body: &Ast, split: Option<&[u8]>) -> io::Result<Vec<Vec<u8>>> {
            self.calls.push((body.clone(), split.map(|bytes| bytes.to_vec())));
            Ok(self.result.clone())
        }
    }

    fn expand_ok(expr: &WordExpr, env: &dyn Env) -> Vec<Vec<u8>> {
        let mut mock = Mock::default();
        expand(expr, env, &mut mock).expect("expands")
    }

    fn bytes(words: &[&[u8]]) -> Vec<Vec<u8>> {
        words.iter().map(|word| word.to_vec()).collect()
    }

    /// The words of a one-line simple command, through 11-08's parser.
    fn parsed(script: &[u8]) -> Vec<WordExpr> {
        let mut lines = crate::parse::parse_bytes(script).expect("parses");
        assert_eq!(lines.len(), 1, "one line");
        let mut cmds = lines.remove(0);
        assert_eq!(cmds.len(), 1, "one command");
        match cmds.remove(0) {
            Ast::Simple { words, .. } => words,
            other => panic!("expected a simple command, got {other:?}"),
        }
    }

    fn expand_script(script: &[u8], env: &dyn Env) -> Vec<Vec<u8>> {
        let mut mock = Mock::default();
        parsed(script)
            .iter()
            .flat_map(|word| expand(word, env, &mut mock).expect("expands"))
            .collect()
    }

    // ---- the store's contract ----

    #[test]
    fn the_writable_store_is_one_object_safe_contract() {
        let mut store = Store::default();
        store.set(b"x", bytes(&[b"a", b"b"]));
        store.set_n(0, bytes(&[b"p", b"q"]));
        assert_eq!(store.get_n(1), bytes(&[b"p"]));
        assert_eq!(store.get_n(2), bytes(&[b"q"]));
        store.set_n(2, bytes(&[b"z"]));
        assert_eq!(store.get(b"*"), bytes(&[b"p", b"z"]));
        assert_eq!(store.count(), 2);
        store.set_n(3, bytes(&[b"tail"]));
        assert_eq!(store.get(b"*"), bytes(&[b"p", b"z", b"tail"]));

        store.define_function(b"f", Some(Ast::Empty));
        assert_eq!(store.function(b"f"), Some(&Ast::Empty));
        store.define_function(b"f", None);
        assert_eq!(store.function(b"f"), None);

        store.unset(b"x");
        assert!(store.get(b"x").is_empty());

        let dynamic: &dyn Vars = &store;
        assert_eq!(dynamic.count(), 3, "Vars is object-safe for the interpreter");
    }

    // ---- the word forms ----

    #[test]
    fn a_literal_is_one_marked_word() {
        assert_eq!(expand_ok(&WordExpr::Literal(b"a\x01*".to_vec()), &Store::default()), bytes(&[b"a\x01*"]));
    }

    #[test]
    fn a_quoted_word_drops_marks_and_expands_nothing() {
        assert_eq!(expand_ok(&WordExpr::Quoted(b"*".to_vec()), &Store::default()), bytes(&[b"*"]));
        assert_eq!(
            expand_ok(&WordExpr::Quoted(b"\x01*".to_vec()), &Store::default()),
            bytes(&[b"*"]),
            "a quoted word carries no marks"
        );
        assert_eq!(
            expand_ok(&WordExpr::Quoted(b"$x".to_vec()), &Store::with(&[(b"x", &[b"v"])])),
            bytes(&[b"$x"]),
            "no expansion inside quotes"
        );
    }

    #[test]
    fn a_list_concatenates_its_elements_lists() {
        let env = Store::with(&[(b"n", &[])]);
        let list = WordExpr::List(vec![WordExpr::Var(b"n".to_vec()), WordExpr::Literal(b"x".to_vec())]);
        assert_eq!(expand_ok(&list, &env), bytes(&[b"x"]), "n=() then x, the checker's case");
        assert_eq!(expand_ok(&WordExpr::List(Vec::new()), &env), Vec::<Vec<u8>>::new());
        assert_eq!(
            expand_ok(
                &WordExpr::List(vec![
                    WordExpr::Literal(b"a".to_vec()),
                    WordExpr::List(vec![WordExpr::Literal(b"b".to_vec()), WordExpr::Literal(b"c".to_vec())]),
                ]),
                &env
            ),
            bytes(&[b"a", b"b", b"c"])
        );
    }

    #[test]
    fn a_variable_is_its_list_and_an_absent_one_is_empty() {
        let env = Store::with(&[(b"x", &[b"a", b"b"]), (b"*", &[b"p", b"q"])]);
        assert_eq!(expand_ok(&WordExpr::Var(b"x".to_vec()), &env), bytes(&[b"a", b"b"]));
        assert_eq!(expand_ok(&WordExpr::Var(b"missing".to_vec()), &env), Vec::<Vec<u8>>::new());
        assert_eq!(
            expand_ok(&WordExpr::Var(b"1".to_vec()), &env),
            bytes(&[b"p"]),
            "$1 is $*(1)"
        );
        assert_eq!(
            expand_ok(&WordExpr::Var(b"3".to_vec()), &env),
            Vec::<Vec<u8>>::new(),
            "an out-of-range positional is empty"
        );
        assert_eq!(
            expand_ok(&WordExpr::Var(b"0".to_vec()), &env),
            Vec::<Vec<u8>>::new(),
            "$0 is the variable named 0, not $*(0)"
        );
    }

    #[test]
    fn a_count_is_one_word() {
        let mut env = Store::with(&[(b"x", &[b"a", b"b"]), (b"*", &[b"p", b"q"])]);
        assert_eq!(expand_ok(&WordExpr::Count(b"x".to_vec()), &env), bytes(&[b"2"]));
        assert_eq!(expand_ok(&WordExpr::Count(b"absent".to_vec()), &env), bytes(&[b"0"]));
        assert_eq!(expand_ok(&WordExpr::Count(b"1".to_vec()), &env), bytes(&[b"1"]));
        assert_eq!(expand_ok(&WordExpr::Count(b"3".to_vec()), &env), bytes(&[b"0"]));
        env.set(b"0", bytes(&[b"a", b"b", b"c"]));
        assert_eq!(
            expand_ok(&WordExpr::Count(b"0".to_vec()), &env),
            bytes(&[b"3"]),
            "$#0 counts the variable 0 (Xdol's n==0 rule)"
        );
    }

    #[test]
    fn a_join_is_one_word_with_single_spaces() {
        let env = Store::with(&[
            (b"x", &[b"a", b"b"]),
            (b"empty", &[]),
            (b"holes", &[b"a", b"", b"b"]),
        ]);
        assert_eq!(expand_ok(&WordExpr::QJoin(b"x".to_vec()), &env), bytes(&[b"a b"]));
        assert_eq!(
            expand_ok(&WordExpr::QJoin(b"empty".to_vec()), &env),
            bytes(&[b""]),
            "zero components give one empty word"
        );
        assert_eq!(
            expand_ok(&WordExpr::QJoin(b"holes".to_vec()), &env),
            bytes(&[b"a  b"]),
            "empty components keep their spaces"
        );
    }

    #[test]
    fn a_general_dollar_form_expands_its_name_first() {
        let env = Store::with(&[(b"i", &[b"x"]), (b"x", &[b"v", b"w"]), (b"*", &[b"p", b"q"])]);
        assert_eq!(
            expand_ok(&WordExpr::VarOf(Box::new(WordExpr::Var(b"i".to_vec()))), &env),
            bytes(&[b"v", b"w"])
        );
        assert_eq!(
            expand_ok(&WordExpr::CountOf(Box::new(WordExpr::Var(b"i".to_vec()))), &env),
            bytes(&[b"2"])
        );
        assert_eq!(
            expand_ok(&WordExpr::QJoinOf(Box::new(WordExpr::Var(b"i".to_vec()))), &env),
            bytes(&[b"v w"])
        );
        let mut mock = Mock::default();
        let error = expand(&WordExpr::VarOf(Box::new(WordExpr::Var(b"*".to_vec()))), &env, &mut mock)
            .expect_err("a two-word name is not a name");
        assert_eq!(error.to_string(), "variable name not singleton!");
    }

    #[test]
    fn a_subscript_takes_one_based_inclusive_ranges() {
        let env = Store::with(&[(b"x", &[b"a", b"b", b"c", b"d"])]);
        let at = |ranges: Vec<SubscriptRange>| WordExpr::Subscript {
            name: Box::new(WordExpr::Literal(b"x".to_vec())),
            ranges,
        };
        assert_eq!(
            expand_ok(&at(vec![SubscriptRange { from: 1, to: Some(2) }]), &env),
            bytes(&[b"a", b"b"])
        );
        assert_eq!(
            expand_ok(&at(vec![SubscriptRange { from: 3, to: None }]), &env),
            bytes(&[b"c", b"d"])
        );
        assert_eq!(
            expand_ok(&at(vec![SubscriptRange { from: 2, to: Some(2) }]), &env),
            bytes(&[b"b"])
        );
        assert_eq!(
            expand_ok(&at(vec![SubscriptRange { from: 9, to: Some(9) }]), &env),
            Vec::<Vec<u8>>::new(),
            "an out-of-range range is dropped"
        );
        assert_eq!(
            expand_ok(&at(vec![SubscriptRange { from: 0, to: Some(2) }]), &env),
            Vec::<Vec<u8>>::new(),
            "the donor's n<1 rule"
        );
        assert_eq!(
            expand_ok(
                &at(vec![
                    SubscriptRange { from: 1, to: Some(2) },
                    SubscriptRange { from: 4, to: Some(4) },
                ]),
                &env
            ),
            bytes(&[b"a", b"b", b"d"]),
            "ranges concatenate in source order"
        );
        assert_eq!(
            expand_ok(&at(vec![SubscriptRange { from: 3, to: Some(9) }]), &env),
            bytes(&[b"c", b"d"]),
            "the donor clamps an overrun to the list's end"
        );
    }

    #[test]
    fn a_dynamic_subscript_expands_its_range_words() {
        let env = Store::with(&[(b"x", &[b"a", b"b", b"c"]), (b"i", &[b"2"])]);
        let at = |words: Vec<WordExpr>| WordExpr::SubscriptWords {
            name: Box::new(WordExpr::Literal(b"x".to_vec())),
            words,
        };
        assert_eq!(
            expand_ok(&at(vec![WordExpr::Literal(b"1-2".to_vec())]), &env),
            bytes(&[b"a", b"b"])
        );
        assert_eq!(
            expand_ok(&at(vec![WordExpr::Var(b"i".to_vec())]), &env),
            bytes(&[b"b"]),
            "$x($i), the donor's dosmnt shape"
        );
        assert_eq!(
            expand_ok(&at(vec![WordExpr::Literal(b"2x".to_vec())]), &env),
            bytes(&[b"b"]),
            "the donor reads the digit prefix and ignores the rest"
        );
        assert_eq!(
            expand_ok(&at(vec![WordExpr::Literal(b"-".to_vec())]), &env),
            Vec::<Vec<u8>>::new()
        );
        assert_eq!(
            expand_ok(&at(vec![WordExpr::Literal(b"2-9".to_vec())]), &env),
            bytes(&[b"b", b"c"])
        );
    }

    #[test]
    fn a_concat_pairs_and_distributes() {
        let env = Store::with(&[(b"x", &[b"a", b"b"])]);
        let concat = |left: WordExpr, right: WordExpr| WordExpr::Concat(vec![left, right]);
        assert_eq!(
            expand_ok(&concat(WordExpr::Literal(b"c".to_vec()), WordExpr::Var(b"x".to_vec())), &env),
            bytes(&[b"ca", b"cb"]),
            "one left element distributes over two right ones"
        );
        assert_eq!(
            expand_ok(&concat(WordExpr::Var(b"x".to_vec()), WordExpr::Literal(b"!".to_vec())), &env),
            bytes(&[b"a!", b"b!"])
        );
        let other = Store::with(&[(b"x", &[b"a", b"b"]), (b"y", &[b"1", b"2"])]);
        assert_eq!(
            expand_ok(&concat(WordExpr::Var(b"x".to_vec()), WordExpr::Var(b"y".to_vec())), &other),
            bytes(&[b"a1", b"b2"])
        );
    }

    #[test]
    fn a_concat_refuses_an_empty_side() {
        let env = Store::with(&[(b"empty", &[])]);
        let concat = WordExpr::Concat(vec![
            WordExpr::Literal(b"a".to_vec()),
            WordExpr::Var(b"empty".to_vec()),
        ]);
        let mut mock = Mock::default();
        let error = expand(&concat, &env, &mut mock).expect_err("a null side is an error");
        assert_eq!(error.to_string(), "null list in concatenation");
        assert_eq!(
            expand_ok(
                &WordExpr::Concat(vec![
                    WordExpr::Var(b"empty".to_vec()),
                    WordExpr::Var(b"empty".to_vec()),
                ]),
                &env
            ),
            Vec::<Vec<u8>>::new(),
            "both sides empty is an empty list, as the donor's `if(lc||rc)` leaves it"
        );
    }

    #[test]
    fn a_concat_refuses_mismatched_lengths() {
        let env = Store::with(&[(b"x", &[b"a", b"b", b"c"]), (b"y", &[b"1", b"2"])]);
        let concat =
            WordExpr::Concat(vec![WordExpr::Var(b"x".to_vec()), WordExpr::Var(b"y".to_vec())]);
        let mut mock = Mock::default();
        let error = expand(&concat, &env, &mut mock).expect_err("lengths above one must match");
        assert_eq!(error.to_string(), "mismatched list lengths in concatenation");
    }

    #[test]
    fn a_backquote_runs_the_injected_runner() {
        let env = Store::default();
        let body = Ast::Brace(vec![Ast::Simple {
            words: vec![WordExpr::Literal(b"echo".to_vec()), WordExpr::Literal(b"p".to_vec())],
            redirs: Vec::new(),
        }]);
        let word = WordExpr::Backquote { split: Some(b":".to_vec()), body: Box::new(body.clone()) };
        let mut mock = Mock { result: bytes(&[b"p", b"q"]), calls: Vec::new() };
        assert_eq!(expand(&word, &env, &mut mock).expect("expands"), bytes(&[b"p", b"q"]));
        assert_eq!(mock.calls, vec![(body, Some(b":".to_vec()))]);
    }

    #[test]
    fn a_pipefd_word_is_the_interpreters_not_the_expanders() {
        let env = Store::default();
        let word = WordExpr::PipeFd { dir: PipeDir::Read, body: Box::new(Ast::Brace(Vec::new())) };
        let mut mock = Mock::default();
        let error = expand(&word, &env, &mut mock).expect_err("the interpreter runs it first");
        assert!(error.to_string().contains("pipe-fd"), "got {error}");
    }

    #[test]
    fn the_checker_word_cases_expand() {
        let env = Store::with(&[(b"x", &[b"a", b"b", b"c"])]);
        assert_eq!(
            expand_script(b"$#x $x(2) $x(2-) $\"x\n", &env),
            bytes(&[b"3", b"b", b"b", b"c", b"a b c"]),
            "the research's verified case"
        );

        let mut mock = Mock { result: bytes(&[b"p", b"q"]), calls: Vec::new() };
        let backquote = WordExpr::Backquote { split: None, body: Box::new(Ast::Brace(Vec::new())) };
        let output = expand(&backquote, &env, &mut mock).expect("expands");
        let mut assigned = Store::with(&[]);
        assigned.set(b"y", output);
        assert_eq!(
            expand_script(b"$#y\n", &assigned),
            bytes(&[b"2"]),
            "the backquote's two words count as 2"
        );

        assert_eq!(
            expand_ok(&WordExpr::Var(b"n".to_vec()), &Store::with(&[(b"n", &[])])),
            Vec::<Vec<u8>>::new(),
            "n=() is an empty list"
        );
        assert_eq!(
            expand_ok(
                &WordExpr::List(vec![
                    WordExpr::Var(b"n".to_vec()),
                    WordExpr::Literal(b"x".to_vec()),
                ]),
                &Store::with(&[(b"n", &[])])
            ),
            bytes(&[b"x"]),
            "n=($n x) is Var then Literal"
        );
        assert_eq!(
            expand_ok(
                &WordExpr::List(vec![
                    WordExpr::Quoted(b"% ".to_vec()),
                    WordExpr::Quoted(b"\t".to_vec()),
                ]),
                &Store::default()
            ),
            bytes(&[b"% ", b"\t"]),
            "prompt=('% ' '\\t') is two quoted words"
        );
    }

    // ---- the ifs splitter ----

    #[test]
    fn the_ifs_splitter_matches_the_donor() {
        let default = b" \t\n";
        assert_eq!(split(b"a b  c\n", default), bytes(&[b"a", b"b", b"c"]));
        assert_eq!(split(b" a ", default), bytes(&[b"a"]), "separator runs make no empty words");
        assert_eq!(split(b"", default), Vec::<Vec<u8>>::new());
        assert_eq!(split(b"abc", b""), bytes(&[b"abc"]), "an empty set appends the whole output");
        assert_eq!(split(b"a:b", b":"), bytes(&[b"a", b"b"]));
        assert_eq!(split(b"a::b:", b":"), bytes(&[b"a", b"b"]));
        assert_eq!(
            split("aé b".as_bytes(), "é".as_bytes()),
            bytes(&[b"a", b" b"]),
            "separators are runes"
        );
        assert_eq!(
            split(b"a\x01b", b"\x01"),
            bytes(&[b"a", b"b"]),
            "a mark byte can be a separator when $ifs says so"
        );
    }
}
