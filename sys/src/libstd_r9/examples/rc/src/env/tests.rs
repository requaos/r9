//! The raw `/env` store: `Vinit` and `addenv`, byte for byte.

use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::harness::{Log, Mock, Run, run_to_exit, run_with};
use crate::interp::Flags;
use crate::sys::Sys;
use crate::word::Env;

fn mock() -> (Mock, Rc<RefCell<Log>>) {
    let log = Rc::new(RefCell::new(Log::default()));
    (Mock { log: log.clone() }, log)
}

fn body(script: &str) -> Ast {
    let mut lines = crate::parse::parse_bytes(&format!("{script}\n").into_bytes()).unwrap();
    lines.remove(0).remove(0)
}

#[test]
fn vinit_splits_nul_lists_skips_fn_entries_and_empty_files() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    {
        let mut log = log.borrow_mut();
        log.env.insert(b"x".to_vec(), b"1\0".to_vec());
        log.env.insert(b"path".to_vec(), b".\0/bin\0".to_vec());
        log.env.insert(b"fn#f".to_vec(), b"fn f { echo hi }\n".to_vec());
        log.env.insert(b"empty".to_vec(), Vec::new());
    }
    store.vinit(&mut sys).expect("vinit reads /env");
    assert_eq!(store.get(b"x"), vec![b"1".to_vec()]);
    assert_eq!(store.get(b"path"), vec![b".".to_vec(), b"/bin".to_vec()]);
    assert_eq!(store.get(b"fn#f"), Vec::<Vec<u8>>::new(), "fn# entries are skipped");
    assert_eq!(store.get(b"empty"), Vec::<Vec<u8>>::new(), "an empty file is absent");
}

#[test]
fn vinit_leaves_every_entry_unchanged() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    log.borrow_mut().env.insert(b"x".to_vec(), b"1\0".to_vec());
    store.vinit(&mut sys).unwrap();
    updenv(&mut sys, &mut store);
    assert!(
        !log.borrow().timeline.iter().any(|event| *event == "env_set"),
        "Vinit clears the change flag"
    );
}

#[test]
fn addenv_writes_each_word_followed_by_a_nul() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    store.set(b"x", vec![b"a".to_vec(), b"b c".to_vec()]);
    updenv(&mut sys, &mut store);
    assert_eq!(log.borrow().env.get(&b"x".to_vec()), Some(&b"a\0b c\0".to_vec()));
}

#[test]
fn addenv_writes_an_empty_list_as_an_empty_file() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    store.set(b"x", Vec::new());
    updenv(&mut sys, &mut store);
    assert_eq!(log.borrow().env.get(&b"x".to_vec()), Some(&Vec::new()));
}

#[test]
fn addenv_writes_a_function_as_fn_quoted_name_source_newline() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    store.define_function(b"f", Some(body("{echo hi}")));
    updenv(&mut sys, &mut store);
    assert_eq!(
        log.borrow().env.get(&b"fn#f".to_vec()),
        Some(&b"fn f {echo hi}\n".to_vec())
    );
}

#[test]
fn addenv_quotes_a_name_that_needs_it() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    store.define_function(b"a b", Some(body("{echo hi}")));
    updenv(&mut sys, &mut store);
    assert_eq!(
        log.borrow().env.get(&b"fn#a b".to_vec()),
        Some(&b"fn 'a b' {echo hi}\n".to_vec())
    );
}

#[test]
fn a_removed_variable_is_removed_from_env() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    log.borrow_mut().env.insert(b"x".to_vec(), b"1\0".to_vec());
    store.unset(b"x");
    updenv(&mut sys, &mut store);
    assert_eq!(log.borrow().env.get(&b"x".to_vec()), None);
}

#[test]
fn a_removed_function_leaves_an_empty_fn_file() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    store.define_function(b"f", Some(body("{echo hi}")));
    updenv(&mut sys, &mut store);
    store.define_function(b"f", None);
    updenv(&mut sys, &mut store);
    assert_eq!(log.borrow().env.get(&b"fn#f".to_vec()), Some(&Vec::new()));
}

#[test]
fn a_name_with_a_slash_is_never_written() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    store.set(b"../escape", vec![b"x".to_vec()]);
    store.set(b"ok", vec![b"y".to_vec()]);
    updenv(&mut sys, &mut store);
    assert_eq!(log.borrow().env.get(&b"../escape".to_vec()), None);
    assert_eq!(log.borrow().env.get(&b"ok".to_vec()), Some(&b"y\0".to_vec()));
}

#[test]
fn updenv_runs_before_an_exec_and_at_exit() {
    let out: Run = run_with("x=1; echo hi", Flags::default(), |_, _| {});
    let log = out.log();
    let set = log.timeline.iter().position(|event| *event == "env_set");
    let fork = log.timeline.iter().position(|event| *event == "fork");
    assert!(set.is_some() && fork.is_some(), "timeline: {:?}", log.timeline);
    assert!(set < fork, "Updenv precedes the fork: {:?}", log.timeline);
    drop(log);

    let out = run_to_exit("y=2", Flags::default(), |_, _| {});
    assert_eq!(out.log.borrow().env.get(&b"y".to_vec()), Some(&b"2\0".to_vec()));
}

#[test]
fn set_n_writes_star_to_env() {
    let mut store = EnvStore::new();
    let (mut sys, log) = mock();
    store.set_n(0, vec![b"a".to_vec(), b"b".to_vec()]);
    updenv(&mut sys, &mut store);
    assert_eq!(log.borrow().env.get(&b"*".to_vec()), Some(&b"a\0b\0".to_vec()));
}
