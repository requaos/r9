mod common;

use common::{Recorder, TempDir};
use devtools::build::mk::{
    BatchRunner, EnvEncoding, MkEngine, ProcessRunner, ShellRunner, encode_list, split_env_list,
};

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
        engine(&dir, "all:V: prog\nprog: a.o b.o\n\tlink $prereq\n%.o: %.c\n\tcompile $stem\n");
    let mut runner = Recorder::new(&dir.path);
    let report = engine.build(&["all".to_string()], &mut runner).unwrap();
    let actions = runner.actions.borrow().clone();
    assert_eq!(actions, vec!["compile a", "compile b", "link a.o b.o"]);
    assert_eq!(report.actions.len(), 3);
    assert_eq!(runner.envs.borrow()[0]["stem"], vec!["a"]);
    assert_eq!(runner.envs.borrow()[2]["newprereq"], vec!["a.o", "b.o"]);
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
    let mut engine = engine(&dir, "all:V: parse.c\n%.c: %.y\n\tyacc $stem\n");
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["all".to_string()], &mut runner).unwrap();
    let envs = runner.envs.borrow();
    assert_eq!(envs[0]["stem"], vec!["parse"]);
    assert_eq!(envs[0]["target"], vec!["parse.c"]);
    assert_eq!(envs[0]["prereq"], vec!["parse.y"]);
}

#[test]
fn a_regex_metarule_expands_its_captures() {
    let dir = TempDir::new("mk-regex");
    dir.write("foo.c", b"x");
    let mut engine = engine(&dir, "all:V: foo.o\n(.*)[.]o$:R: \\1.c\n\tcompile $stem1\n");
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["all".to_string()], &mut runner).unwrap();
    assert_eq!(runner.actions.borrow().clone(), vec!["compile foo"]);
    assert!(dir.join("foo.o").exists());
}

#[test]
fn include_reads_another_mkfile() {
    let dir = TempDir::new("mk-include");
    dir.write("common.mk", b"CC = cc\n%.o: %.c\n\t${CC} -c $stem\n");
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
    let mut engine = engine(&dir, "all:V: forever\nforever:V:\n\trun\n");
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
    let mut engine = engine(&dir, "all:V: prog\nprog: a.o\n\tlink\n%.o: %.c\n\tcompile\n");
    engine.nflag = true;
    let mut runner = Recorder::new(&dir.path);
    let report = engine.build(&["all".to_string()], &mut runner).unwrap();
    let recipes: Vec<&str> = report.actions.iter().map(|a| a.recipe.trim_end()).collect();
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
    let mut engine = engine(&dir, "all:V: a.o b.o\n%.o: %.c\n\tcompile $stem\n");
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
    let mut engine = engine(&dir, "out: in\n\tcp in out\n");
    let mut runner = ProcessRunner { echo: false, dry_run: false };
    engine.build(&["out".to_string()], &mut runner).unwrap();
    assert_eq!(std::fs::read(dir.join("out")).unwrap(), b"hello\n");
}

fn plan_env(plan: &devtools::build::mk::ShellPlan, name: &str) -> Option<String> {
    plan.env.iter().find(|(n, _)| n == name).and_then(|(_, v)| v.clone())
}

#[test]
fn a_recipe_goes_verbatim_to_rc_dash_e_with_lists_in_the_environment() {
    let dir = TempDir::new("mk-verbatim");
    dir.write("a.c", b"a");
    dir.write("b.c", b"b");
    let mkfile = "MKSHELL=/bin/rc\nCFLAGS=-w -O\nprog: a.c b.c\n\tfor(i in $prereq) echo '$CFLAGS' $i\n\techo ${CFLAGS} $#prereq\n";
    let mut engine = engine(&dir, mkfile);
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["prog".to_string()], &mut runner).unwrap();
    let plans = runner.plans.borrow();
    let plan = &plans[0];
    assert_eq!(plan.program, "/bin/rc");
    assert_eq!(plan.args, vec!["-I", "-e"]);
    assert_eq!(
        plan.stdin, "for(i in $prereq) echo '$CFLAGS' $i\necho ${CFLAGS} $#prereq\n",
        "mk must not expand the recipe"
    );
    assert_eq!(plan_env(plan, "prereq").as_deref(), Some("a.c\0b.c"));
    assert_eq!(plan_env(plan, "CFLAGS").as_deref(), Some("-w\0-O"));
    assert_eq!(plan_env(plan, "target").as_deref(), Some("prog"));
    assert_eq!(plan_env(plan, "alltarget").as_deref(), Some("prog"));
    assert_eq!(plan_env(plan, "newprereq").as_deref(), Some("a.c\0b.c"));
    assert_eq!(plan_env(plan, "nproc").as_deref(), Some("0"));
    assert_eq!(plan_env(plan, "pid"), Some(std::process::id().to_string()));
    // An empty list is removed from the child's environment.
    assert_eq!(plan_env(plan, "stem"), None);
    assert_eq!(plan_env(plan, "newmember"), None);
    assert!(plan.env.iter().any(|(n, v)| n == "stem" && v.is_none()));
    // What mk prints expands its own variables but not inside quotes.
    assert_eq!(
        runner.actions.borrow()[0],
        "for(i in a.c b.c) echo '$CFLAGS' $i\necho -w -O $#prereq"
    );
}

#[test]
fn no_min_use_drops_dash_e_and_regex_rules_export_stem_n() {
    let dir = TempDir::new("mk-attrs");
    dir.write("x.c", b"x");
    let mut engine =
        engine(&dir, "MKSHELL=/bin/rc\nall:VE: x.o\n\tcheck\n(.*)\\.o:R: \\1.c\n\tcc $stem1\n");
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["all".to_string()], &mut runner).unwrap();
    let plans = runner.plans.borrow();
    assert_eq!(plans[0].args, vec!["-I", "-e"]);
    assert_eq!(plans[0].stdin, "cc $stem1\n");
    assert_eq!(plan_env(&plans[0], "stem1").as_deref(), Some("x"));
    assert_eq!(plan_env(&plans[0], "stem"), None);
    assert_eq!(plans[1].args, vec!["-I"]);
}

#[test]
fn unexported_variables_stay_out_of_the_recipe_environment() {
    let dir = TempDir::new("mk-noexport");
    let mut engine = engine(&dir, "SECRET=U=hidden\nSHOWN=yes\nall:V:\n\techo $SHOWN\n");
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["all".to_string()], &mut runner).unwrap();
    let plan = &runner.plans.borrow()[0];
    assert_eq!(plan_env(plan, "SHOWN").as_deref(), Some("yes"));
    assert!(plan.env.iter().all(|(n, _)| n != "SECRET"));
    assert_eq!(engine.vars["SECRET"], vec!["hidden"]);
}

#[test]
fn archive_members_become_newmember() {
    let dir = TempDir::new("mk-member");
    let mut engine = engine(
        &dir,
        "lib.a:V: lib.a(x.o) lib.a(y.o)\n\tar r lib.a $newmember\nlib.a(%.o):V:\n\ttrue\n",
    );
    let mut runner = Recorder::new(&dir.path);
    engine.build(&["lib.a".to_string()], &mut runner).unwrap();
    let envs = runner.envs.borrow();
    let last = envs.last().unwrap();
    assert_eq!(last["newmember"], vec!["x.o", "y.o"]);
}

#[test]
fn lists_encode_with_nul_and_decode_like_readenv() {
    let words: Vec<String> = vec!["a".into(), String::new(), "b c".into()];
    assert_eq!(encode_list(&words, EnvEncoding::Nul).as_deref(), Some("a\0b c"));
    assert_eq!(encode_list(&words, EnvEncoding::Space).as_deref(), Some("a b c"));
    assert_eq!(encode_list(&[String::new()], EnvEncoding::Nul), None);
    assert_eq!(split_env_list(b"a\0b c\0"), vec!["a", "b c"]);
}

#[test]
fn comments_and_continuations_in_headers_follow_assline() {
    let dir = TempDir::new("mk-assline");
    let engine = engine(&dir, "OFILES=a.o\\\n\tb.o # the objects\nX='#' y\n");
    assert_eq!(engine.vars["OFILES"], vec!["a.o", "b.o"]);
    assert_eq!(engine.vars["X"], vec!["#", "y"]);
}

#[test]
fn backquote_assignments_run_the_shell() {
    let dir = TempDir::new("mk-bquote");
    dir.write("one.c", b"");
    dir.write("two.c", b"");
    let engine = engine(
        &dir,
        "MKSHELL=/bin/sh\nX=`{echo a b}\nY=pre`{echo mid}post\nC=`{ls *.c}\nQ='`{echo no}'\n",
    );
    assert_eq!(engine.vars["X"], vec!["a", "b"]);
    assert_eq!(engine.vars["Y"], vec!["premidpost"]);
    assert_eq!(engine.vars["C"], vec!["one.c", "two.c"]);
    assert_eq!(engine.vars["Q"], vec!["`{echo no}"]);
}

#[test]
fn backquote_sees_earlier_variables_in_its_environment() {
    let dir = TempDir::new("mk-bquote-env");
    let engine = engine(&dir, "MKSHELL=/bin/sh\nA=x y\nB=`{echo $A z}\n");
    assert_eq!(engine.vars["B"], vec!["x", "y", "z"]);
}

#[test]
fn a_failing_step_fails_the_recipe() {
    let dir = TempDir::new("mk-dash-e");
    let mut engine = engine(&dir, "MKSHELL=/bin/sh\nt:\n\tfalse\n\ttouch t\n");
    let mut runner = ProcessRunner { echo: false, dry_run: false };
    let error = engine.build(&["t".to_string()], &mut runner).unwrap_err();
    assert!(error.contains("exit status"), "{error}");
    assert!(!dir.join("t").exists());
}

#[test]
fn the_shell_not_mk_expands_the_recipe() {
    let dir = TempDir::new("mk-shell-expands");
    let mut engine = engine(
        &dir,
        "MKSHELL=/bin/sh\nX=val\nout: in\n\techo '$X' $X $prereq > out\n\techo $target >> out\nin:\n\ttouch in\n",
    );
    let mut runner = ProcessRunner { echo: false, dry_run: false };
    engine.build(&["out".to_string()], &mut runner).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("out")).unwrap(), "$X val in\nout\n");
}
