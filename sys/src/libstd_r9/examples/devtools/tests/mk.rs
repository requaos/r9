mod common;

use common::{Recorder, TempDir};
use devtools::build::mk::{BatchRunner, MkEngine, ProcessRunner, ShellRunner};

fn engine(dir: &TempDir, text: &str) -> MkEngine {
    let mut engine = MkEngine::new(&dir.path);
    engine.parse_text("mkfile", text).unwrap();
    engine
}

#[test]
fn a_dag_runs_prerequisites_before_the_dependent() {
    let dir = TempDir::new("mk-dag");
    dir.write("a.c", b"a");
    dir.write("b.c", b"b");
    let mut engine =
        engine(&dir, "all:V: prog\nprog: a.o b.o\n    link $prereq\n%.o: %.c\n    compile $stem\n");
    let mut runner = Recorder::new(&dir.path);
    let report = engine.build(&["all".to_string()], &mut runner).unwrap();
    let actions = runner.actions.borrow().clone();
    assert_eq!(actions, vec!["compile a", "compile b", "link a.o b.o"]);
    assert_eq!(report.actions.len(), 3);
    assert_eq!(runner.envs.borrow()[0]["stem"], "a");
    assert_eq!(runner.envs.borrow()[2]["newprereq"], "a.o b.o");
    assert!(dir.join("prog").exists());
    // A second build is up to date.
    let mut runner = Recorder::new(&dir.path);
    let report = engine.build(&["all".to_string()], &mut runner).unwrap();
    assert!(report.up_to_date);
    assert!(runner.actions.borrow().is_empty());
}

#[test]
fn a_percent_metarule_carries_the_stem_and_the_new_prerequisites() {
    let dir = TempDir::new("mk-meta");
    dir.write("parse.y", b"grammar");
    let mut engine = engine(&dir, "all:V: parse.c\n%.c: %.y\n    yacc $stem\n");
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["all".to_string()], &mut runner).unwrap();
    let envs = runner.envs.borrow();
    assert_eq!(envs[0]["stem"], "parse");
    assert_eq!(envs[0]["target"], "parse.c");
    assert_eq!(envs[0]["prereq"], "parse.y");
}

#[test]
fn a_regex_metarule_expands_its_captures() {
    let dir = TempDir::new("mk-regex");
    dir.write("foo.c", b"x");
    let mut engine = engine(&dir, "all:V: foo.o\n(.*)[.]o$:R: \\1.c\n    compile $stem1\n");
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["all".to_string()], &mut runner).unwrap();
    assert_eq!(runner.actions.borrow().clone(), vec!["compile foo"]);
    assert!(dir.join("foo.o").exists());
}

#[test]
fn include_reads_another_mkfile() {
    let dir = TempDir::new("mk-include");
    dir.write("common.mk", b"CC = cc\n%.o: %.c\n    ${CC} -c $stem\n");
    dir.write("x.c", b"x");
    let mut engine = engine(&dir, "<common.mk\nall:V: x.o\n");
    assert_eq!(engine.vars["CC"], vec!["cc".to_string()]);
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["all".to_string()], &mut runner).unwrap();
    assert_eq!(runner.actions.borrow()[0], "cc -c x");
}

#[test]
fn a_virtual_target_is_never_a_file_and_always_runs() {
    let dir = TempDir::new("mk-virtual");
    let mut engine = engine(&dir, "all:V: forever\nforever:V:\n    run\n");
    let mut runner = Recorder::new(&dir.path);
    let first = engine.build(&["all".to_string()], &mut runner).unwrap();
    assert_eq!(first.actions.len(), 1);
    let mut runner = Recorder::new(&dir.path);
    let second = engine.build(&["all".to_string()], &mut runner).unwrap();
    assert_eq!(second.actions.len(), 1);
    assert!(!dir.join("forever").exists());
}

#[test]
fn a_cycle_is_rejected() {
    let dir = TempDir::new("mk-cycle");
    let mut engine = engine(&dir, "a: b\nb: a\n");
    let mut runner = Recorder::new(&dir.path);
    let error = engine.build(&["a".to_string()], &mut runner).unwrap_err();
    assert!(error.contains("cycle"), "{error}");
}

#[test]
fn dry_run_reports_the_order_and_changes_nothing() {
    let dir = TempDir::new("mk-dry");
    dir.write("a.c", b"a");
    let mut engine = engine(&dir, "all:V: prog\nprog: a.o\n    link\n%.o: %.c\n    compile\n");
    engine.nflag = true;
    let mut runner = Recorder::new(&dir.path);
    let report = engine.build(&["all".to_string()], &mut runner).unwrap();
    let recipes: Vec<&str> = report.actions.iter().map(|a| a.recipe.as_str()).collect();
    assert_eq!(recipes, vec!["compile", "link"]);
    assert!(runner.actions.borrow().is_empty());
    assert!(!dir.join("a.o").exists());
    assert!(!dir.join("prog").exists());
}

#[test]
fn a_batch_runner_can_take_a_whole_level() {
    let dir = TempDir::new("mk-batch");
    dir.write("a.c", b"a");
    dir.write("b.c", b"b");
    let mut engine = engine(&dir, "all:V: a.o b.o\n%.o: %.c\n    compile $stem\n");
    struct Batch(Recorder, Vec<usize>);
    impl ShellRunner for Batch {
        fn run(&mut self, job: &devtools::build::mk::RecipeJob) -> Result<(), String> {
            self.0.run(job)
        }
    }
    impl BatchRunner for Batch {
        fn run_batch(
            &mut self,
            jobs: &[devtools::build::mk::RecipeJob],
        ) -> Vec<Result<(), String>> {
            self.1.push(jobs.len());
            jobs.iter().map(|job| self.0.run(job)).collect()
        }
    }
    let mut runner = Batch(Recorder::new(&dir.path), Vec::new());
    engine.build_parallel(&["all".to_string()], &mut runner).unwrap();
    assert_eq!(runner.1, vec![2]);
}

#[test]
fn the_host_runner_executes_a_recipe() {
    let dir = TempDir::new("mk-shell");
    dir.write("in", b"hello\n");
    let mut engine = engine(&dir, "out: in\n    cp in out\n");
    let mut runner = ProcessRunner { echo: false, dry_run: false };
    engine.build(&["out".to_string()], &mut runner).unwrap();
    assert_eq!(std::fs::read(dir.join("out")).unwrap(), b"hello\n");
}
