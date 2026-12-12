//! Host pins for the `/bin/rc` spill engine.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use r9_cc::proto::CcResponse;
use r9_cc::runner::{
    CmdExecutor, CommandExecutor, ExecOutput, ExecPlan, INLINE_ARG_LIMIT, MockExecutor, RC_PATH,
    Runner,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_root(tag: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("r9-cc-run-{tag}-{}-{n}", std::process::id()));
    fs::create_dir_all(&root).expect("temp root");
    root
}

fn cmd_of(len: usize) -> String {
    "a".repeat(len)
}

#[test]
fn spill_threshold_is_ninety_six_bytes_and_multiline() {
    let root = temp_root("threshold");
    let runner = Runner::with_executor(root.clone(), MockExecutor::new());
    assert_eq!(INLINE_ARG_LIMIT, 96);

    let inline = cmd_of(96);
    let plan = runner.plan(1, &inline, false);
    assert_eq!(plan.program, PathBuf::from(RC_PATH));
    assert_eq!(plan.argv, vec![String::from("-c"), inline]);
    assert!(plan.script.is_none());
    assert!(!plan.background);

    let spilled = cmd_of(97);
    let plan = runner.plan(2, &spilled, false);
    assert_eq!(plan.argv, vec![root.join("cmd_2.rc").to_string_lossy().into_owned()]);
    assert_eq!(plan.script, Some(root.join("cmd_2.rc")));

    let multiline = String::from("echo one\necho two");
    assert!(Runner::<MockExecutor>::needs_spill(&multiline));
    assert!(Runner::<MockExecutor>::needs_spill(&cmd_of(97)));
    assert!(!Runner::<MockExecutor>::needs_spill(&cmd_of(96)));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn foreground_spill_writes_the_script_and_cleans_up() {
    let root = temp_root("cleanup");
    let executor = ProbeExecutor {
        output: ExecOutput { code: 3, stdout: b"hi".to_vec(), stderr: b"e".to_vec() },
        ..ProbeExecutor::default()
    };
    let mut runner = Runner::with_executor(root.clone(), executor);
    let cmd = "echo this command is deliberately longer than ninety-six bytes so it spills to rc\n";
    let response = runner.handle_exec(42, cmd, false);
    assert_eq!(response.exit_code, 3);
    assert_eq!(response.stdout, b"hi".to_vec());
    assert_eq!(response.stderr, b"e".to_vec());

    let plans = runner.executor().plans();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].script, Some(root.join("cmd_42.rc")));
    assert_eq!(runner.executor().script_contents, cmd.as_bytes());
    assert!(!root.join("cmd_42.rc").exists(), "foreground spill must be removed");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn inline_foreground_runs_rc_dash_c() {
    let root = temp_root("inline");
    let mut executor = MockExecutor::new();
    executor.queue_output(ExecOutput { code: 0, stdout: b"ok".to_vec(), stderr: Vec::new() });
    let mut runner = Runner::with_executor(root.clone(), executor);
    let response = runner.handle_exec(7, "ls /srv", false);
    assert_eq!(response.exit_code, 0);
    assert_eq!(response.stdout, b"ok".to_vec());
    let plans = runner.executor().plans();
    assert_eq!(plans[0].argv, vec![String::from("-c"), String::from("ls /srv")]);
    assert!(plans[0].script.is_none());
    assert!(!root.join("cmd_7.rc").exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn background_jobs_return_a_pid_without_waiting() {
    let root = temp_root("background");
    let mut executor = MockExecutor::new();
    executor.queue_pid(1234);
    let bg_cmd = format!("migd --serve --listen 0.0.0.0:564 --tag {}", "x".repeat(80));
    assert!(Runner::<MockExecutor>::needs_spill(&bg_cmd));
    let mut runner = Runner::with_executor(root.clone(), executor);
    let response = runner.handle_exec(8, &bg_cmd, true);
    assert_eq!(response.exit_code, 0);
    assert_eq!(response.pid, Some(1234));
    assert_eq!(response.stdout, b"1234\n".to_vec());
    assert_eq_plan(runner.executor().plans(), &root, &bg_cmd);

    let script = root.join("cmd_8.rc");
    assert_eq!(fs::read(&script).unwrap(), bg_cmd.as_bytes());
    let _ = fs::remove_file(&script);
    let _ = fs::remove_dir_all(root);
}

fn assert_eq_plan(plans: &[ExecPlan], root: &Path, cmd: &str) {
    assert_eq!(plans.len(), 1);
    assert!(plans[0].background);
    assert_eq!(plans[0].program, PathBuf::from(RC_PATH));
    assert_eq!(plans[0].argv, vec![root.join("cmd_8.rc").to_string_lossy().into_owned()]);
    assert_eq!(fs::read(root.join("cmd_8.rc")).unwrap(), cmd.as_bytes());
}

#[test]
fn executor_errors_become_exit_one_and_still_clean_up() {
    let root = temp_root("errors");
    let mut runner = Runner::with_executor(root.clone(), FailingExecutor);
    let cmd = "echo this command is deliberately longer than ninety-six bytes so it spills to rc";
    let response = runner.handle_exec(9, cmd, false);
    assert_eq!(response.exit_code, 1);
    assert!(String::from_utf8_lossy(&response.stderr).contains("exec /bin/rc failed"));
    assert!(!root.join("cmd_9.rc").exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn real_executor_builds_a_plan_the_daemon_can_run() {
    // Only the plan is pinned here; the command path is exercised on r9.
    let root = temp_root("real");
    let runner = Runner::new(root.clone());
    let plan = runner.plan(1, "echo hi", false);
    assert_eq!(plan.program, PathBuf::from(RC_PATH));
    assert_eq!(&plan.argv, &vec![String::from("-c"), String::from("echo hi")]);
    let _ = CommandExecutor;
    let _ = CcResponse::ok(1, Vec::new());
    let _ = fs::remove_dir_all(root);
}

#[derive(Default)]
struct ProbeExecutor {
    plans: Vec<ExecPlan>,
    script_contents: Vec<u8>,
    output: ExecOutput,
}

impl CmdExecutor for ProbeExecutor {
    fn run(&mut self, plan: &ExecPlan) -> io::Result<ExecOutput> {
        self.plans.push(plan.clone());
        if let Some(script) = &plan.script {
            self.script_contents = fs::read(script)?;
        }
        Ok(self.output.clone())
    }

    fn spawn_detached(&mut self, plan: &ExecPlan) -> io::Result<u32> {
        self.plans.push(plan.clone());
        Ok(7)
    }
}

impl ProbeExecutor {
    fn plans(&self) -> &[ExecPlan] {
        &self.plans
    }
}

struct FailingExecutor;

impl CmdExecutor for FailingExecutor {
    fn run(&mut self, _plan: &ExecPlan) -> io::Result<ExecOutput> {
        Err(io::Error::new(io::ErrorKind::NotFound, "no /bin/rc"))
    }

    fn spawn_detached(&mut self, _plan: &ExecPlan) -> io::Result<u32> {
        Err(io::Error::new(io::ErrorKind::NotFound, "no /bin/rc"))
    }
}
